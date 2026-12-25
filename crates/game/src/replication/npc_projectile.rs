//! Tracked fire actions for native tower, crystal, minion, and ranged hero projectiles.

use halcyon_data::{
    EntityTemplate, GWEN_BOOMSTICK_PROJECTILE, IDRIS_RANGED_PROJECTILE, TemplateRole,
    hero_basic_attack_profile, is_valid_hero_basic_projectile,
};
use halcyon_protocol::{
    BuffApplication, BuffDefinition, BuffPrefix, ProjectileAction, ProjectileFire,
};
use halcyon_sim::{ActorView, Entity, Event, Kind, World};
use halcyon_sim::{
    CombatEvent,
    maps::blitz::{BlitzVariant, blitz_lane_peer_weapon},
};

use super::{Batch, slots::tower_aggro::View};
use crate::abilities::legacy::ringo;
#[cfg(test)]
use crate::transport::Delivery;
use crate::{Message, Room};

mod treant;
mod weapon;
pub(crate) use weapon::Reservations;

const TOWER_PROFILE: u32 = 403_962_522;
const MINION_PROFILE: u32 = 6_148_364;
const DRAGON_MOUTH_PROFILE: u32 = 0x4620_047c;

/// 040D, 040E and 040F share the 32-bit key used by 0410. Allocate
/// once per launch, before recipient filtering. A simulation ID or a
/// separate basic-attack counter can alias an in-flight skill shot.
pub(crate) struct ProjectileIds(u32);

impl ProjectileIds {
    const FIRST: u32 = 2_200;
    const LAST: u32 = u32::MAX - 1;

    pub(crate) fn allocate(&mut self) -> u32 {
        let current = self.0;
        self.0 = if current == Self::LAST {
            Self::FIRST
        } else {
            current + 1
        };
        current
    }
}

impl Default for ProjectileIds {
    fn default() -> Self {
        Self(Self::FIRST)
    }
}

#[derive(Clone, Copy)]
enum Sight {
    Visible,
    DebitOnly,
    /// A witness of the target's death can still use its old slot.
    Committed {
        double_down: Option<u32>,
    },
    /// A split also needs a distinct, witnessed primary slot.
    Split {
        primary: u32,
    },
}

#[derive(Clone)]
pub(crate) struct Shot {
    sight: Sight,
    lyra_heavy: Option<halcyon_sim::LyraHeavyRelease>,
    perk_timer: Option<BuffPrefix>,
    unlearned_jump_jets: bool,
    wire_id: u32,
    source: u32,
    target: u32,
    profile: u32,
    scalar: f32,
    operand: u16,
    projectile: Option<halcyon_sim::ProjectileId>,
}

fn entity_by_id(world: &World, id: u32) -> Option<(usize, ActorView<'_>)> {
    world
        .entities
        .binary_search_by_key(&id, |e| e.id)
        .ok()
        .map(|i| (i, world.entities.view(i)))
}

fn minion_scalar(role: TemplateRole, target: &Entity) -> Option<f32> {
    match (role, target.kind) {
        (TemplateRole::MinionLead3v3, Kind::Hero) => Some(47.),
        (TemplateRole::MinionLead3v3, Kind::Minion) => Some(62.),
        (TemplateRole::MinionRanged3v3, Kind::Hero)
        | (
            TemplateRole::MinionRange5v5
            | TemplateRole::MinionSiege5v5
            | TemplateRole::MinionCaptain5v5,
            Kind::Hero,
        ) => Some(14.),
        (TemplateRole::MinionRanged3v3, Kind::Minion)
        | (
            TemplateRole::MinionRange5v5
            | TemplateRole::MinionSiege5v5
            | TemplateRole::MinionCaptain5v5,
            Kind::Minion,
        ) => Some(46.5),
        (
            TemplateRole::MinionRanged3v3
            | TemplateRole::MinionLead3v3
            | TemplateRole::MinionRange5v5
            | TemplateRole::MinionSiege5v5
            | TemplateRole::MinionCaptain5v5,
            Kind::Tower | Kind::Crystal | Kind::Armory | Kind::Neutral,
        ) => Some(100.),
        (
            TemplateRole::Hero
            | TemplateRole::Tower3v3
            | TemplateRole::Tower5v5
            | TemplateRole::Crystal3v3
            | TemplateRole::Crystal5v5
            | TemplateRole::MinionTank3v3
            | TemplateRole::MinionMelee5v5
            | TemplateRole::CombatNeutral
            | TemplateRole::VisionDevice
            | TemplateRole::SceneryOrShop,
            Kind::Hero | Kind::Minion | Kind::Tower | Kind::Crystal | Kind::Armory | Kind::Neutral,
        ) => None,
    }
}

fn profile(source: &Entity, target: &Entity, level: u8) -> Option<(u32, f32, u16)> {
    let shooter = EntityTemplate::from_raw(source.type_id)?;
    let role = shooter.role();
    match (source.kind, role) {
        (Kind::Tower, TemplateRole::Tower3v3) => Some((TOWER_PROFILE, 0., 112)),
        (Kind::Tower, TemplateRole::Tower5v5) => Some((TOWER_PROFILE, 0., 113)),
        (Kind::Crystal, TemplateRole::Crystal5v5) => Some((TOWER_PROFILE, 0., 114)),
        (
            Kind::Minion,
            TemplateRole::MinionRanged3v3
            | TemplateRole::MinionLead3v3
            | TemplateRole::MinionRange5v5
            | TemplateRole::MinionSiege5v5
            | TemplateRole::MinionCaptain5v5,
        ) => Some((
            MINION_PROFILE,
            halcyon_sim::maps::rise_lane::weapon(source, target, level)
                .or_else(|| minion_scalar(role, target))?,
            79,
        )),
        (Kind::Neutral, TemplateRole::CombatNeutral) => match shooter {
            EntityTemplate::BlitzMiddleSentry
            | EntityTemplate::JungleMinionBlitzMiddleSentry
            | EntityTemplate::BlitzAllySentry
            | EntityTemplate::HfGoldMiner
            | EntityTemplate::JungleMinionGoldMiner => Some((MINION_PROFILE, 0.0, 42)),
            EntityTemplate::HfCrystalMiner | EntityTemplate::JungleMinionCrystalMiner => {
                Some((MINION_PROFILE, 0.0, 43))
            }
            EntityTemplate::Ghostwing => Some((DRAGON_MOUTH_PROFILE, 0.0, 60)),
            EntityTemplate::BlackclawUncaptured | EntityTemplate::BlackclawCaptured => {
                Some((DRAGON_MOUTH_PROFILE, 0.0, 59))
            }
            _ => None,
        },
        (
            Kind::Hero | Kind::Minion | Kind::Tower | Kind::Crystal | Kind::Armory | Kind::Neutral,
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
            | TemplateRole::VisionDevice
            | TemplateRole::SceneryOrShop,
        ) => None,
    }
}

impl Shot {
    fn ringo_split(
        &mut self,
        world: &World,
        shot: halcyon_sim::CastProjectile,
        next: &mut ProjectileIds,
    ) -> Option<Self> {
        use halcyon_data::RingoAttack;
        use halcyon_sim::{CastProjectile, CastTarget};
        let CastProjectile {
            id: projectile,
            target: CastTarget::Entity(target),
        } = shot
        else {
            return None;
        };
        if self.projectile == Some(projectile)
            || (self.operand != RingoAttack::Default.projectile(true).operand
                && self.operand != RingoAttack::Critical.projectile(true).operand)
        {
            return None;
        }
        let (_, owner) = entity_by_id(world, self.source)?;
        let (_, secondary) = entity_by_id(world, target)?;
        if owner.type_id != EntityTemplate::Ringo.as_raw()
            || owner.team == secondary.team
            || target == self.target
            || secondary.hp() <= 0.
        {
            return None;
        }
        // Keep the pair consecutive even when the allocator wraps. All
        // recipients see the same IDs, even those missing the second target.
        let wire_id = if self.wire_id == ProjectileIds::LAST {
            next.allocate()
        } else {
            self.wire_id
        };
        self.wire_id = next.allocate();
        Some(Self {
            wire_id,
            target,
            projectile: Some(projectile),
            profile: RingoAttack::SPLIT.muzzle_primary,
            operand: RingoAttack::SPLIT.operand,
            sight: Sight::Split {
                primary: self.target,
            },
            ..self.clone()
        })
    }

    fn from_event(world: &World, event: &Event, ids: &mut ProjectileIds) -> Option<Self> {
        let Event::Combat(CombatEvent::NpcProjectile {
            id: _,
            source,
            target,
            committed_lane_weapon,
        }) = *event
        else {
            return None;
        };
        let (_, a) = entity_by_id(world, source)?;
        if let Some(scalar) = committed_lane_weapon {
            return Some(Self {
                sight: Sight::Committed { double_down: None },
                lyra_heavy: None,
                perk_timer: None,
                unlearned_jump_jets: false,
                wire_id: ids.allocate(),
                source,
                target,
                profile: MINION_PROFILE,
                scalar,
                operand: 79,
                projectile: None,
            });
        }
        let (_, b) = entity_by_id(world, target)?;
        if a.team == b.team || a.hp() <= 0. || b.hp() <= 0. {
            return None;
        }
        let (profile, mut scalar, operand) = profile(&a, &b, a.level())?;
        if profile == MINION_PROFILE
            && world
                .blitz_state()
                .is_some_and(|blitz| blitz.variant == BlitzVariant::Standard)
            && let Some(template) = EntityTemplate::from_raw(a.type_id)
                .filter(|template| template.is_aral_lane_minion())
        {
            if b.kind == Kind::Hero {
                // Stock 040D uses the grown raw weapon value before hero defense.
                scalar = a.replicated_stats().weapon_power;
            } else if b.kind == Kind::Minion
                && EntityTemplate::from_raw(b.type_id)
                    .is_some_and(EntityTemplate::is_aral_lane_minion)
                && let Some(peer_weapon) = blitz_lane_peer_weapon(template, a.level())
            {
                scalar = peer_weapon;
            }
        }
        Some(Self {
            sight: Sight::Visible,
            lyra_heavy: None,
            perk_timer: None,
            unlearned_jump_jets: false,
            wire_id: ids.allocate(),
            source,
            target,
            profile,
            scalar,
            operand,
            projectile: None,
        })
    }

    #[cfg(test)]
    fn from_hero_attack(
        world: &World,
        event: &Event,
        alt_swing: bool,
        frame_events: &[Event],
        next_wire_id: &mut ProjectileIds,
    ) -> Option<Self> {
        let profile = super::npc_attack::Profile::read(world, event, alt_swing, frame_events);
        let direct = weapon::Direct::read(world, event, profile, alt_swing, frame_events)?;
        let muzzle = direct.muzzle;
        Some(direct.fire(muzzle, next_wire_id))
    }

    fn project(&self, view: &View, visible: &impl Fn(u32) -> bool) -> Option<Message> {
        if matches!(self.sight, Sight::DebitOnly) || !visible(self.source) || !visible(self.target)
        {
            return None;
        }
        let a = view.slot(self.source)?;
        let b = view.slot(self.target)?;
        if let Sight::Split { primary } = self.sight
            && (!visible(primary) || view.slot(primary)? == b)
        {
            return None;
        }
        ProjectileAction::FireTracked(ProjectileFire {
            projectile: self.wire_id,
            profile_word: self.profile,
            values: [self.scalar],
            operand: self.operand,
            slots: [a, a, b],
            padding: &[0; 5],
        })
        .message()
    }

    pub(crate) fn energy_debit(&self, view: &View) -> Option<Message> {
        let heavy = self.lyra_heavy?;
        (heavy.energy_spent > 0. && view.knows(self.source)).then(|| {
            halcyon_protocol::ResourceChange {
                actor: u32::from(super::wire_id(self.source)),
                value: -heavy.energy_spent,
                index: halcyon_protocol::ActorResource::Energy.raw(),
                set_mode: 0,
                flags: [1, 0],
            }
            .message()
        })
    }

    fn append_messages(
        &self,
        view: &View,
        visible: &impl Fn(u32) -> bool,
        out: &mut Batch,
    ) -> bool {
        let shot = self.project(view, visible);
        let fired = shot.is_some();
        // All 72 releases in ff8a37e1 put the actual energy debit immediately
        // before tracked fire and the attack reset immediately after it.
        // A seat that sees Lyra but not her target still needs the debit.
        if fired || visible(self.source) {
            out.extend(self.energy_debit(view));
        }
        out.extend(shot);
        if let Some(heavy) = self.lyra_heavy
            && fired
        {
            out.push(
                halcyon_protocol::ModifyCooldownBody::from_mode(
                    u32::from(super::wire_id(self.source)),
                    crate::abilities::cooldowns::SHARED_ATTACK_KEY,
                    heavy.cooldown_seconds,
                    halcyon_protocol::CooldownMode::Set,
                )
                .encode_padded(),
            );
        }
        // c65272bb: 21 attack starts, but only the 20 visible rocket
        // launches carry the adjustment. Jump Jets was unlearned throughout.
        if fired && self.unlearned_jump_jets {
            out.push(
                halcyon_protocol::ModifyCooldownBody::from_mode(
                    u32::from(super::wire_id(self.source)),
                    halcyon_data::fnv1a_32_const("Ability__Baron__B"),
                    0.,
                    halcyon_protocol::CooldownMode::Adjust,
                )
                .encode_padded(),
            );
        }
        if let Some(prefix) = self.perk_timer
            && (fired || prefix.definition != BuffDefinition::SkyeJumpJetsPending.as_raw())
            && visible(self.source)
            && view.slot(self.source).is_some()
        {
            out.push(
                BuffApplication {
                    prefix,
                    extras: None,
                    suffix: &[0; 6],
                }
                .to_message()
                .expect("valid Gwen perk timer"),
            );
        }
        fired
    }
}

pub(crate) fn batch(shots: &[Shot], view: &View, visible: impl Fn(u32) -> bool) -> Batch {
    let mut out = Vec::new();
    for shot in shots {
        shot.append_messages(view, &visible, &mut out);
    }
    out
}

#[cfg(test)]
pub(crate) fn collect_into_frames(
    room: &mut Room,
    events: &[Event],
    parities: &[bool],
    frames: &mut [super::SeatTickFrame],
) {
    let plan = crate::abilities::hero_wire::contacts::Plan::prepare(room, events);
    let releases = super::npc_attack::Releases::prepare(room, &plan, parities, &[]);
    collect_prepared(room, events, parities, &releases, frames);
}

pub(crate) fn collect_prepared(
    room: &mut Room,
    events: &[Event],
    parities: &[bool],
    releases: &super::npc_attack::Releases,
    frames: &mut [super::SeatTickFrame],
) {
    let mut shots = Vec::new();
    for (idx, e) in events.iter().enumerate() {
        if let Some(shot) = Shot::from_event(&room.world, e, &mut room.ability_wire.projectile_ids)
        {
            shots.push(shot);
        } else if let Some((mut shot, secondary)) = weapon::project(
            &room.world,
            &mut room.ability_wire,
            &room.picks,
            e,
            releases.get(idx).map(|release| release.profile),
            parities.get(idx).copied().unwrap_or(false),
            events,
        ) {
            if let Event::Combat(CombatEvent::GwenProjectile {
                source,
                perk_recharge_seconds: Some(seconds),
                ..
            }) = e
            {
                let actor = u32::from(super::wire_id(*source));
                shot.perk_timer = Some(BuffPrefix::timed_self(
                    actor,
                    room.allocate_combat_buff_instance(),
                    BuffDefinition::GwenPerkTimer,
                    *seconds,
                ));
            } else if entity_by_id(&room.world, shot.source)
                .is_some_and(|(_, actor)| actor.type_id == EntityTemplate::Skye.as_raw())
            {
                // All 92 Skye projectiles in c65272bb immediately precede 605.
                shot.perk_timer = Some(room.ability_wire.skye_launch(shot.source, room.world.tick));
            }
            if let Some(extra) = secondary
                && let Some(split) =
                    shot.ringo_split(&room.world, extra, &mut room.ability_wire.projectile_ids)
            {
                shots.push(split);
            }
            shots.push(shot);
        }
    }
    treant::collect(room, events, frames);
    if !shots.is_empty() {
        project_shots(room, &shots, frames);
    }
    retire(room, events);
}

/// A weapon can fire and lose its target in one step. Resolve both
/// impacts and launches before retiring witnesses, including on steps
/// without any visible shots.
pub(super) fn retire(room: &mut Room, events: &[Event]) {
    for event in events {
        if let Event::Combat(CombatEvent::ProjectileEnded { projectile, .. }) = event {
            for view in &mut room.scene_views {
                view.forget_projectile(*projectile);
            }
        }
    }
}

fn project_shots(room: &mut Room, shots: &[Shot], frames: &mut [super::SeatTickFrame]) {
    let full_broadcast = !room.legacy_aral();
    for (i, seat) in room.seats.iter().enumerate() {
        let ready = seat.scene_events_ready();
        if !ready {
            continue;
        }
        let Some(peer) = seat.gameplay_peer() else {
            continue;
        };
        let Some(frame) = frames.get_mut(i) else {
            continue;
        };
        let visible = &room.visible[usize::from(room.world.entities[i].team)];
        let view = &mut room.scene_views[i];
        let available = !peer.unavailable();
        // A secondary fire immediately precedes its primary and inherits
        // the primary release's place in this viewer's frame.
        for group in shots.split_inclusive(|s| !matches!(s.sight, Sight::Split { .. })) {
            let primary = group.last().expect("nonempty fire group");
            let follows_hit = primary
                .projectile
                .is_some_and(|id| frame.displaced_shots.contains(&id));
            let first_shot = frame.phase3_cast_launch.len();
            for shot in group {
                if shot.append_messages(
                    view,
                    &|id| {
                        full_broadcast
                            || visible.contains(&id)
                            || ((match primary.sight {
                                Sight::Committed { .. } => id == primary.target,
                                Sight::DebitOnly => id == primary.source,
                                _ => false,
                            }) && room
                                .dead_actors
                                .iter()
                                .any(|d| d.witnessed_by(id, i, peer.generation)))
                    },
                    if follows_hit {
                        &mut frame.phase4_impacts_health
                    } else {
                        &mut frame.phase3_cast_launch
                    },
                ) && let Some(id) = shot.projectile
                {
                    if available {
                        view.remember_projectile(id, peer.generation);
                    }
                    if !follows_hit
                        && !full_broadcast
                        && let Sight::Committed {
                            double_down: Some(instance),
                        } = shot.sight
                    {
                        ringo::before_shot(frame, first_shot, shot.source, instance);
                    }
                }
            }
        }
    }
    room.publish_observer_projectiles(shots);
}

#[cfg(test)]
pub(crate) fn publish(room: &mut Room, events: &[Event], parities: &[bool]) {
    let mut frames = vec![super::SeatTickFrame::default(); room.seats.len()];
    collect_into_frames(room, events, parities, &mut frames);
    for (seat, frame) in room.seats.iter().zip(frames) {
        if !frame.phase3_cast_launch.is_empty()
            && let Some(peer) = seat.gameplay_peer()
        {
            peer.send(Delivery::Private(frame.phase3_cast_launch));
        }
    }
}

pub(crate) fn recordable(m: &Message) -> bool {
    let Ok(halcyon_protocol::Fields::Projectile(ProjectileAction::FireTracked(f))) = m.fields()
    else {
        return false;
    };
    let [a, owner, b] = f.slots;
    if f.padding != [0; 5] || a != owner || a == b {
        return false;
    }
    match (f.profile_word, f.operand) {
        (treant::PROFILE, raw) if halcyon_protocol::TreantOrbSelector::from_repr(raw).is_some() => {
            treant::valid_slots(a, b) && f.values[0].to_bits() == 0
        }
        (TOWER_PROFILE, 113) => {
            (2..=199).contains(&a) && (2..=199).contains(&b) && f.values[0].to_bits() == 0
        }
        (TOWER_PROFILE, 114) => {
            matches!(a, 2 | 6 | 7 | 8) && (2..=199).contains(&b) && f.values[0].to_bits() == 0
        }
        (TOWER_PROFILE, 112) => {
            matches!(a, 3..=7 | 11..=15 | 52..=199)
                && (16..200).contains(&b)
                && f.values[0].to_bits() == 0
        }
        (MINION_PROFILE, 79) => {
            let target = match b {
                14..=23 => Kind::Hero,
                0..=13 | 24..=51 => Kind::Tower,
                52..=199 => Kind::Minion,
                _ => return false,
            };
            let rise_lane = (52..200).contains(&a)
                && (1..=halcyon_sim::maps::rise_lane::MAX_LEVEL).any(|level| {
                    halcyon_sim::maps::rise_lane::ranged_weapon(target, level) == Some(f.values[0])
                });
            rise_lane
                || (22..200).contains(&a)
                    && matches!(b, 1 | 3..=7 | 9 | 11..=199)
                    && ([14., 47., 46.5, 62., 100.].contains(&f.values[0])
                        || (4..=12).any(|level| {
                            let growth = f32::from(level - 1_u8);
                            f.values[0] == 10. + 4. * growth
                                || f.values[0] == 32. + 15. * growth
                                || [EntityTemplate::LeadMinion, EntityTemplate::RangedMinion]
                                    .into_iter()
                                    .any(|template| {
                                        blitz_lane_peer_weapon(template, level) == Some(f.values[0])
                                    })
                        }))
        }
        (MINION_PROFILE, 42..=44) => {
            (2..=199).contains(&a) && (2..=199).contains(&b) && f.values[0].to_bits() == 0
        }
        (DRAGON_MOUTH_PROFILE, 59 | 60) => {
            (2..=199).contains(&a) && (2..=199).contains(&b) && f.values[0].to_bits() == 0
        }
        (profile_word, operand) if is_valid_hero_basic_projectile(profile_word, operand) => {
            f.values[0].to_bits() == 0 && (1..200).contains(&b)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use halcyon_sim::CombatEvent;

    mod ringo_shots;

    use super::*;
    #[test]
    fn towers_basics_and_spells_use_one_launch_sequence() {
        let mut world = World::new(1, 10);
        world.use_sovereigns_rise_5v5(None).unwrap();
        world.entities[0].type_id = EntityTemplate::Celeste.as_raw();
        let tower = world
            .entities
            .iter()
            .find(|e| e.kind == Kind::Tower && e.team == 0)
            .unwrap()
            .id;
        let npc = CombatEvent::NpcProjectile {
            // Mapping the simulation ID directly to the wire used to
            // alias the first live ability projectile.
            id: ProjectileIds::FIRST - u32::from(super::super::messages::wire_id(0)),
            source: tower,
            target: 2,
            committed_lane_weapon: None,
        }
        .into();
        let attack = CombatEvent::Attack {
            source: 1,
            target: 2,
            projectile: Some(halcyon_sim::ProjectileId::Hero(7)),
        }
        .into();
        let mut state = crate::abilities::AbilityWireState::default();
        let ids = &mut state.projectile_ids;
        let spell = ids.allocate();
        let npc = Shot::from_event(&world, &npc, ids).unwrap();
        let basic = Shot::from_hero_attack(&world, &attack, false, &[], ids).unwrap();
        assert_eq!(
            [npc.wire_id, basic.wire_id, ids.allocate()],
            [spell + 1, spell + 2, spell + 3]
        );
        let mut view = View::default();
        register(&mut view, tower, 9);
        register(&mut view, 1, 14);
        register(&mut view, 2, 19);
        let left = batch(&[npc.clone(), basic.clone()], &view, |_| true);
        let right = batch(&[npc, basic], &view, |_| true);
        assert_eq!(left.len(), 2);
        assert_eq!(left, right);
        assert_eq!(ids.allocate(), spell + 4);
    }

    #[test]
    fn rise_minion_fire_and_captain_effects_match_recorded_bodies() {
        use crate::{
            Opcode,
            modes::aral::fixtures::bytes,
            replication::{captain, messages::wire_id},
        };
        use halcyon_protocol::Fields;
        use halcyon_sim::{TICK_HZ, maps::rise_lane::CaptainEffect};

        let mut world = World::new(5, 10);
        world.use_solo_mid_lane().unwrap();
        world.tick = 19 * TICK_HZ - 1;
        for _ in 0..4 * TICK_HZ {
            world.step();
        }
        world.tick = 97 * TICK_HZ - 1;
        world.step();
        let entity = |template: &str| {
            let tpl = template.parse::<u16>().unwrap();
            world
                .entities
                .iter()
                .find(|e| e.type_id == tpl || (tpl == 265 && e.kind == Kind::Hero))
                .unwrap_or_else(|| panic!("missing template {tpl}"))
        };
        let mut counts = [0; 3];
        for row in include_str!("../modes/scene/fixtures/rise_lane.tsv")
            .lines()
            .skip(1)
        {
            let [_, opcode, source, target, body]: [&str; 5] = row
                .split_whitespace()
                .collect::<Vec<_>>()
                .try_into()
                .unwrap();
            let message = Message::new(u16::from_str_radix(opcode, 16).unwrap(), bytes(body));
            match message.fields().unwrap() {
                Fields::Projectile(ProjectileAction::FireTracked(f)) => {
                    assert!(recordable(&message), "{row}");
                    assert_eq!(
                        profile(entity(source), entity(target), 1),
                        Some((f.profile_word, f.values[0], f.operand)),
                        "{row}"
                    );
                    counts[0] += 1;
                }
                Fields::BuffApplication(b) => {
                    let base = u32::from(wire_id(0));
                    let effect = CaptainEffect {
                        source: b.prefix.source - base,
                        instance: b.prefix.instance - base,
                        started: 0,
                    };
                    let checkpoint = !message.is(Opcode::ApplyBuffCompact);
                    let mut grant = captain::apply(b.prefix.target - base, effect, 0, checkpoint);
                    assert_eq!(grant.opcode, message.opcode);
                    if !checkpoint {
                        grant.pad_transport_body();
                    }
                    assert_eq!(grant.body, message.body, "{row}");
                    counts[1 + usize::from(checkpoint)] += 1;
                }
                _ => panic!("unexpected action {row}"),
            }
        }
        assert_eq!(counts, [5, 2, 1]);
    }

    fn register(view: &mut View, id: u32, slot: u8) {
        let mut b = [0; 122];
        b[8..12].copy_from_slice(&(id + 1499).to_be_bytes());
        b[116] = slot;
        view.declarations(&[Message::known(crate::Opcode::EntitySpawn, b)]);
    }
    #[test]
    fn aral_lane_launches_and_impacts_match_both_level_three_arrows() {
        use crate::{Opcode, modes::aral::fixtures::bytes, replication::messages};
        use halcyon_protocol::{Fields, ImpactBody};
        use halcyon_sim::{Command, Position, TICK_HZ};
        for (template, slot, fire, impact) in [
            // ARAL 00 #95199 -> #95326 -> #95364.
            (
                EntityTemplate::RangedMinion,
                3,
                "00003edb005dd10c425e0000004f1a1a270000000000",
                "0000376900003e4ec1f6aaab00050400000000000000",
            ),
            // ARAL 00 #89318 -> #89516 -> #89609.
            (
                EntityTemplate::LeadMinion,
                2,
                "00003b55005dd10c42940000004f2323280000000000",
                "0000376800003784c22471c700050400000000000000",
            ),
        ] {
            let expected = Message::known(Opcode::FireProjectile, bytes(fire));
            let Fields::Projectile(ProjectileAction::FireTracked(f)) = expected.fields().unwrap()
            else {
                panic!("expected minion arrow")
            };
            let mut world = World::new(77, 6);
            world.use_six_human_roster().unwrap();
            world.use_aral_lane().unwrap();
            for offset in [0, slot] {
                world.tick = (15 + offset) * TICK_HZ + 17 * (23 * TICK_HZ + 1) - 1;
                world.step();
            }
            let find = |team, template: EntityTemplate| {
                world
                    .entities
                    .iter()
                    .position(|e| e.team == team && e.type_id == template.as_raw())
                    .unwrap()
            };
            let a = find(0, template);
            let b = find(1, EntityTemplate::TankMinion);
            let (source, target) = (world.entities[a].id, world.entities[b].id);
            world.entities.set_position(a, Position { x: -3.5, y: 4.5 });
            world.entities.set_position(b, Position { x: -3., y: 4.5 });
            world.entities.set_order(a, Command::Attack(target));
            let mut view = View::default();
            register(&mut view, source, f.slots[0]);
            register(&mut view, target, f.slots[2]);
            let mut out = Vec::new();
            for _ in 0..2 * TICK_HZ {
                for event in world.step() {
                    match event {
                        Event::Combat(CombatEvent::NpcProjectile {
                            source: s,
                            target: t,
                            ..
                        }) if (s, t) == (source, target) => {
                            let mut shot =
                                Shot::from_event(&world, &event, &mut ProjectileIds::default())
                                    .unwrap();
                            shot.wire_id = f.projectile;
                            out.push(shot.project(&view, &|_| true).unwrap());
                        }
                        Event::Combat(CombatEvent::Damage {
                            source: s,
                            target: t,
                            ..
                        }) if (s, t) == (source, target) => {
                            messages::append_combat(&mut out, &world, &event, |_| true);
                        }
                        _ => {}
                    }
                }
                if out.len() >= 2 {
                    break;
                }
            }
            assert_eq!(out.len(), 2, "{template:?}: {out:?}");
            assert_eq!(out[0], expected);
            assert!(out[1].is(Opcode::HealthImpact));
            let mut expected = ImpactBody::read_body(&bytes(impact)).unwrap();
            expected.source = u32::from(messages::wire_id(source));
            expected.target = u32::from(messages::wire_id(target));
            assert_eq!(ImpactBody::read_body(&out[1].body).unwrap(), expected);
        }
    }

    #[test]
    fn standard_blitz_minion_fire_on_hero_carries_the_grown_weapon_value() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_blitz().unwrap();
        world.install_map_data(data).unwrap();
        let target = world.entities[0].id;
        for (slot, template, weapon) in [
            (2, EntityTemplate::LeadMinion, 77.),
            (3, EntityTemplate::RangedMinion, 22.),
        ] {
            world.tick = halcyon_sim::map_blitz::BLITZ_WAVE_START + slot * halcyon_sim::TICK_HZ - 1;
            world.step();
            let source = world
                .entities
                .iter()
                .find(|entity| entity.type_id == template.as_raw() && entity.team == 1)
                .unwrap()
                .id;
            let event = CombatEvent::NpcProjectile {
                committed_lane_weapon: None,
                id: 40_000,
                source,
                target,
            }
            .into();
            let shot = Shot::from_event(&world, &event, &mut ProjectileIds::default()).unwrap();
            assert_eq!(
                (shot.profile, shot.operand, shot.scalar),
                (MINION_PROFILE, 79, weapon)
            );
            let mut view = View::default();
            register(&mut view, source, 52);
            register(&mut view, target, 16);
            let message = shot.project(&view, &|_| true).unwrap();
            assert!(recordable(&message));
        }
    }

    #[test]
    fn standard_blitz_minion_fire_on_lane_peer_uses_peer_weapon_value() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_blitz().unwrap();
        world.install_map_data(data).unwrap();
        let first = halcyon_sim::map_blitz::BLITZ_WAVE_START;
        world.tick = first - 1;
        for _ in 0..=3 * halcyon_sim::TICK_HZ {
            world.step();
        }
        let minion = |template: EntityTemplate, team| {
            world
                .entities
                .iter()
                .find(|entity| entity.type_id == template.as_raw() && entity.team == team)
                .unwrap()
                .id
        };
        let target = minion(EntityTemplate::TankMinion, 0);
        for (template, scalar) in [
            (EntityTemplate::LeadMinion, 86.),
            (EntityTemplate::RangedMinion, 64.5),
        ] {
            let source = minion(template, 1);
            let event = CombatEvent::NpcProjectile {
                committed_lane_weapon: None,
                id: 40_000,
                source,
                target,
            }
            .into();
            let shot = Shot::from_event(&world, &event, &mut ProjectileIds::default()).unwrap();
            assert_eq!(shot.scalar, scalar);
            let mut view = View::default();
            register(&mut view, source, 52);
            register(&mut view, target, 53);
            assert!(recordable(&shot.project(&view, &|_| true).unwrap()));
        }
    }

    #[test]
    fn varya_beam_releases_play_both_basic_selectors_without_a_tracked_spear() {
        use halcyon_protocol::PlayTargetAbilityBody;

        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.select_hero(0, "Varya", data).unwrap();
        let attack = Event::Combat(CombatEvent::Attack {
            source: world.entities[0].id,
            target: world.entities[1].id,
            projectile: Some(halcyon_sim::ProjectileId::Hero(7)),
        });
        let mut next = ProjectileIds(30_000);
        for (alt, expected) in [(false, 13), (true, 14)] {
            let release =
                crate::replication::npc_attack::release(&world, &attack, alt, &[], |_| true)
                    .unwrap();
            let body = PlayTargetAbilityBody::read_body(&release.body).unwrap();
            assert_eq!(body.selector, expected);
            assert!(Shot::from_hero_attack(&world, &attack, alt, &[], &mut next).is_none());
        }
        assert_eq!(next.0, 30_000);
        assert_eq!(
            halcyon_data::hero_slot_projectile_def_idx(
                EntityTemplate::Varya.as_raw(),
                halcyon_data::AbilitySlot::A
            ),
            Some(132)
        );
    }

    #[test]
    fn standard_blitz_ringo_publishes_only_the_deferred_basic_muzzle() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.select_hero(0, "Ringo", data).unwrap();
        world.use_blitz().unwrap();
        let source = world.entities[0].id;
        let target = world.entities[1].id;
        let mut wire_id = ProjectileIds(30_000);
        assert!(
            Shot::from_hero_attack(
                &world,
                &CombatEvent::Attack {
                    projectile: None,
                    source,
                    target
                }
                .into(),
                false,
                &[],
                &mut wire_id
            )
            .is_none()
        );
        let launch = CombatEvent::RingoProjectile {
            projectile: Some(halcyon_sim::ProjectileId::Hero(7)),
            source,
            target,
            release_tick: 42,
        }
        .into();
        let shot = Shot::from_hero_attack(&world, &launch, false, &[], &mut wire_id).unwrap();
        assert_eq!(shot.operand, 89);
        assert_eq!(shot.projectile, Some(halcyon_sim::ProjectileId::Hero(7)));
        let mut view = View::default();
        register(&mut view, source, 52);
        register(&mut view, target, 16);
        let message = shot.project(&view, &|_| true).unwrap();
        assert!(recordable(&message));
    }

    #[test]
    fn gwen_boomstick_tracked_fire_matches_the_stock_pair() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(11, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.enable_builtin_hero_kits();
        world.select_hero(0, "Gwen", data).unwrap();
        world.use_blitz().unwrap();
        let source = world.entities[0].id;
        let target = world.entities[1].id;
        let startup = CombatEvent::Attack {
            projectile: None,
            source,
            target,
        }
        .into();
        let projectile = |charged| {
            CombatEvent::GwenProjectile {
                projectile: None,
                source,
                target,
                charged,
                perk_recharge_seconds: None,
                release_tick: 0,
            }
            .into()
        };
        let mut next = ProjectileIds(30_000);
        assert!(Shot::from_hero_attack(&world, &startup, true, &[], &mut next).is_none());
        let special =
            Shot::from_hero_attack(&world, &projectile(true), true, &[], &mut next).unwrap();
        let normal =
            Shot::from_hero_attack(&world, &projectile(false), true, &[], &mut next).unwrap();
        assert_eq!(
            (special.profile, special.operand, special.scalar),
            (0xa489_ef8e, 27, 0.)
        );
        assert_eq!(
            (normal.profile, normal.operand, normal.scalar),
            (0x8bcf_c1eb, 25, 0.)
        );
        assert!(is_valid_hero_basic_projectile(
            special.profile,
            special.operand
        ));
        assert!(!is_valid_hero_basic_projectile(
            special.profile,
            normal.operand
        ));
    }

    #[test]
    fn rise_baron_adjusts_unlearned_jump_jets_only_after_a_published_rocket() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(11, 10, data).unwrap();
        world.select_hero(0, "Baron", data).unwrap();
        world.use_sovereigns_rise_5v5(Some(data)).unwrap();
        world.enable_builtin_hero_kits();
        world.entities.set_ability_ranks(0, [1, 0, 0]);
        let source = world.entities[0].id;
        let target = world
            .entities
            .iter()
            .find(|a| a.kind == Kind::Hero && a.team != world.entities[0].team)
            .unwrap()
            .id;
        let attack = CombatEvent::Attack {
            projectile: None,
            source,
            target,
        }
        .into();
        let mut next = ProjectileIds(30_000);
        assert!(Shot::from_hero_attack(&world, &attack, false, &[], &mut next).is_none());
        assert_eq!(next.0, 30_000);
        let attack = CombatEvent::BaronProjectile {
            projectile: Some(halcyon_sim::ProjectileId::Hero(7)),
            source,
            target,
            release_tick: 41,
        }
        .into();
        let shot = Shot::from_hero_attack(&world, &attack, false, &[], &mut next).unwrap();
        let mut view = View::default();
        register(&mut view, source, 23);
        let mut out = Vec::new();
        assert!(!shot.append_messages(&view, &|_| true, &mut out));
        register(&mut view, target, 18);
        assert!(!shot.append_messages(&view, &|id| id != source, &mut out));
        assert!(!shot.append_messages(&view, &|id| id != target, &mut out));
        assert!(out.is_empty());
        assert!(shot.append_messages(&view, &|_| true, &mut out));
        assert_eq!(out.len(), 2);
        assert!(
            matches!(out[0].fields(), Ok(halcyon_protocol::Fields::Projectile(ProjectileAction::FireTracked(f))) if f.operand == 10)
        );
        // c65272bb 41.482 s, remapped 1523 -> 1500.
        assert_eq!(
            out[1],
            Message::known(
                crate::Opcode::ModifyCooldown,
                [0, 0, 5, 220, 0x85, 0x5e, 0xbf, 0x2f, 0, 0, 0, 0, 0, 0]
            )
        );
        world.entities.set_ability_ranks(0, [1, 1, 0]);
        let learned = Shot::from_hero_attack(&world, &attack, true, &[], &mut next).unwrap();
        out.clear();
        assert!(learned.append_messages(&view, &|_| true, &mut out));
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn standard_baron_tracked_fire_waits_for_launch_and_retains_release_binding() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(11, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.enable_builtin_hero_kits();
        world.select_hero(0, "Baron", data).unwrap();
        world.use_blitz().unwrap();
        let source = world.entities[0].id;
        let target = world.entities[1].id;
        let mut next = ProjectileIds(30_000);
        let release = CombatEvent::Attack {
            projectile: None,
            source,
            target,
        }
        .into();
        assert!(Shot::from_hero_attack(&world, &release, false, &[], &mut next).is_none());
        assert_eq!(next.0, 30_000);
        let launch = CombatEvent::BaronProjectile {
            projectile: Some(halcyon_sim::ProjectileId::Hero(7)),
            source,
            target,
            release_tick: 41,
        }
        .into();
        let shot = Shot::from_hero_attack(&world, &launch, false, &[], &mut next).unwrap();
        let profile = hero_basic_attack_profile(EntityTemplate::Baron)
            .unwrap()
            .projectile
            .unwrap();
        assert_eq!((shot.wire_id, next.0), (30_000, 30_001));
        assert_eq!(shot.projectile, Some(halcyon_sim::ProjectileId::Hero(7)));
        assert_eq!(
            (shot.profile, shot.operand),
            (profile.muzzle_for_swing(false), 10)
        );
        let mut view = View::default();
        register(&mut view, source, 52);
        register(&mut view, target, 53);
        assert!(recordable(&shot.project(&view, &|_| true).unwrap()));
        assert_eq!(batch(&[shot], &view, |_| true).len(), 1);
    }

    #[test]
    fn shot_uses_its_own_id_and_each_receivers_live_slots() {
        let mut world = World::new(7, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        let tower = world
            .entities
            .iter()
            .find(|e| world.aral_structure_slot(e.id) == Some(7))
            .unwrap();
        let target = world
            .entities
            .iter()
            .find(|e| e.team != tower.team && e.kind == Kind::Hero)
            .unwrap();
        let (a, b) = (tower.id, target.id);
        let event = Event::Combat(CombatEvent::NpcProjectile {
            committed_lane_weapon: None,
            id: 3000,
            source: a,
            target: b,
        });
        let shot = Shot::from_event(&world, &event, &mut ProjectileIds(4499)).unwrap();
        let mut view = View::default();
        register(&mut view, a, 7);
        assert!(shot.project(&view, &|_| true).is_none());
        register(&mut view, b, 17);
        assert!(shot.project(&view, &|id| id == a).is_none());
        assert!(shot.project(&view, &|id| id == b).is_none());
        let mut msg = shot.project(&view, &|_| true).unwrap();
        assert_eq!(msg.body[..4], 4499u32.to_be_bytes());
        assert_eq!(msg.body[14..17], [7, 7, 17]);
        assert!(recordable(&msg));
        msg.body[19] = 1;
        assert!(!recordable(&msg));
        register(&mut view, b + 1000, 17);
        assert!(shot.project(&view, &|_| true).is_none());
        register(&mut view, b, 18);
        assert_eq!(
            shot.project(&view, &|_| true).unwrap().body[14..17],
            [7, 7, 18]
        );
        assert!(
            Shot::from_event(
                &world,
                &Event::Combat(CombatEvent::Attack {
                    source: a,
                    target: b,
                    projectile: None
                }),
                &mut ProjectileIds::default(),
            )
            .is_none()
        );
    }

    #[test]
    fn solo_tower_projectile_requires_the_declared_target_and_current_visibility() {
        let mut world = World::new(1, 10);
        world.use_solo_mid_lane().unwrap();
        world.tick = 45 * halcyon_sim::TICK_HZ - 1;
        world.step();
        let target = world
            .entities
            .iter()
            .find(|e| e.kind == Kind::Minion && matches!(e.type_id, 335..=337) && e.team == 1)
            .unwrap()
            .id;
        let shot = Shot::from_event(
            &world,
            &Event::Combat(CombatEvent::NpcProjectile {
                committed_lane_weapon: None,
                id: 900,
                source: 510,
                target,
            }),
            &mut ProjectileIds::default(),
        )
        .unwrap();
        let mut view = View::default();
        register(&mut view, 510, 9);
        assert!(shot.project(&view, &|_| true).is_none());
        register(&mut view, target, 53);
        assert!(shot.project(&view, &|a| a != target).is_none());
        let m = shot.project(&view, &|_| true).unwrap();
        assert_eq!(m.body[12..17], [0, 113, 9, 9, 53]);
        assert!(recordable(&m));
        register(&mut view, target + 3000, 53);
        assert!(shot.project(&view, &|_| true).is_none());
        // 5v5 outer turrets also emit tracked shots (operand 113) against enemy heroes.
        let hero_shot = Shot::from_event(
            &world,
            &Event::Combat(CombatEvent::NpcProjectile {
                committed_lane_weapon: None,
                id: 901,
                source: 510,
                target: 2,
            }),
            &mut ProjectileIds::default(),
        )
        .unwrap();
        assert_eq!(hero_shot.operand, 113);
        // Same-team entity cannot emit tracked shot.
        assert!(
            Shot::from_event(
                &world,
                &Event::Combat(CombatEvent::NpcProjectile {
                    committed_lane_weapon: None,
                    id: 902,
                    source: 510,
                    target: 1,
                }),
                &mut ProjectileIds::default(),
            )
            .is_none()
        );
    }

    #[test]
    fn minion_scalar_is_selected_only_for_measured_combinations() {
        let mut world = World::new(2, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        world.tick = 15 * halcyon_sim::TICK_HZ - 1;
        world.step();
        let mut source = world
            .entities
            .iter()
            .find(|e| e.kind == Kind::Minion)
            .unwrap()
            .clone();
        let opposing_minion = world
            .entities
            .iter()
            .find(|e| e.kind == Kind::Minion && e.team != source.team)
            .unwrap();
        let hero = &world.entities[0];
        let structure = world
            .entities
            .iter()
            .find(|e| e.kind == Kind::Crystal)
            .unwrap();
        for (k, h, m) in [(287, 14., 46.5), (288, 47., 62.)] {
            source.type_id = k;
            for (target, val) in [(hero, h), (opposing_minion, m), (structure, 100.)] {
                assert_eq!(profile(&source, target, 1), Some((MINION_PROFILE, val, 79)));
            }
        }
        // Higher minion wave levels must still emit tracked 0x040D projectiles.
        let source_idx = world.entities.gameplay_index(source.id).unwrap();
        world.entities.set_level(source_idx, 3);
        world.entities[source_idx].type_id = 288;
        assert_eq!(
            profile(&world.entities[source_idx], &world.entities[0], 1),
            Some((MINION_PROFILE, 47., 79))
        );
        world.entities[source_idx].type_id = 289;
        assert!(profile(&world.entities[source_idx], &world.entities[0], 1).is_none());
    }

    #[test]
    fn covers_hf_towers_5v5_crystals_and_ranged_hero_projectiles() {
        let mut world = World::new(5, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        let mut view = View::default();
        register(&mut view, 1, 16);
        register(&mut view, 2, 17);

        let mut crystal_5v5 = world.entities[0].clone();
        crystal_5v5.kind = Kind::Crystal;
        crystal_5v5.type_id = EntityTemplate::VainCrystalHome5v5.as_raw();
        assert_eq!(
            profile(&crystal_5v5, &world.entities[1], 1),
            Some((TOWER_PROFILE, 0., 114))
        );
        for slot in [6u8, 7u8] {
            let crystal_msg = ProjectileAction::FireTracked(ProjectileFire {
                projectile: 2465,
                profile_word: TOWER_PROFILE,
                values: [0.0],
                operand: 114,
                slots: [slot, slot, 14],
                padding: &[0; 5],
            })
            .message()
            .unwrap();
            assert!(
                recordable(&crystal_msg),
                "5v5 Crystal slot {slot} FireTracked must be recordable"
            );
        }

        let mut hf_tower = world.entities[0].clone();
        hf_tower.kind = Kind::Tower;
        hf_tower.type_id = EntityTemplate::HfOuterTurret.as_raw();
        assert_eq!(
            profile(&hf_tower, &world.entities[1], 1),
            Some((TOWER_PROFILE, 0., 112))
        );

        let mut next_wire = ProjectileIds(30_000);
        // Baron: single muzzle 0x36e8_3e16 operand 10
        world.entities[0].type_id = EntityTemplate::Baron.as_raw();
        let baron_shot = Shot::from_hero_attack(
            &world,
            &Event::Combat(CombatEvent::Attack {
                source: 1,
                target: 2,
                projectile: None,
            }),
            false,
            &[],
            &mut next_wire,
        )
        .unwrap();
        assert_eq!((baron_shot.profile, baron_shot.operand), (0x36e8_3e16, 10));
        let baron_msg = baron_shot.project(&view, &|_| true).unwrap();
        assert!(recordable(&baron_msg));

        // Skye: alternating LeftGun (0x77b4_b72a) / RightGun (0xb1ab_2985) operand 108
        world.entities[0].type_id = EntityTemplate::Skye.as_raw();
        let [skye_p, skye_a] = [false, true].map(|alt| {
            let mut state = crate::abilities::AbilityWireState::default();
            let projectile = halcyon_sim::ProjectileId::Hero(9);
            let play = CombatEvent::Attack {
                source: 1,
                target: 2,
                projectile: Some(projectile),
            }
            .into();
            assert!(weapon::collect(&world, &mut state, &[], &play, alt, &[]).is_none());
            let fire = CombatEvent::BasicProjectile {
                source: 1,
                target: 2,
                projectile,
                release_tick: world.tick,
                secondary: None,
            }
            .into();
            world.tick += 4;
            weapon::collect(&world, &mut state, &[], &fire, !alt, &[])
                .unwrap()
                .0
        });
        assert_eq!((skye_p.profile, skye_p.operand), (0x77b4_b72a, 108));
        assert_eq!((skye_a.profile, skye_a.operand), (0xb1ab_2985, 108));
        assert!(recordable(&skye_p.project(&view, &|_| true).unwrap()));
        assert!(recordable(&skye_a.project(&view, &|_| true).unwrap()));

        // Only a real ranged release fires a chakram, even with Crystal Path.
        let data = halcyon_data::GameData::builtin();
        let mut idris_world = World::from_data(5, 6, data).unwrap();
        idris_world.use_six_human_roster().unwrap();
        idris_world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        idris_world.select_hero(0, "Idris", data).unwrap();
        idris_world.use_aral_lane().unwrap();
        idris_world.entities[0].item_stats.crystal = 120.0;
        assert!(
            Shot::from_hero_attack(
                &idris_world,
                &Event::Combat(CombatEvent::Attack {
                    source: 1,
                    target: 2,
                    projectile: None
                }),
                false,
                &[],
                &mut next_wire,
            )
            .is_none()
        );
        let projectile = halcyon_sim::ProjectileId::Hero(7);
        let mut state = crate::abilities::AbilityWireState::default();
        let play = CombatEvent::Attack {
            source: 1,
            target: 2,
            projectile: Some(projectile),
        }
        .into();
        assert!(weapon::collect(&idris_world, &mut state, &[], &play, false, &[]).is_none());
        let fire = CombatEvent::BasicProjectile {
            source: 1,
            target: 2,
            projectile,
            release_tick: idris_world.tick,
            secondary: None,
        }
        .into();
        idris_world.tick += 4;
        let (idris_cp, _) =
            weapon::collect(&idris_world, &mut state, &[], &fire, false, &[]).unwrap();
        assert_eq!((idris_cp.profile, idris_cp.operand), (0x3e32_70a0, 122));
        assert!(recordable(&idris_cp.project(&view, &|_| true).unwrap()));
    }

    #[test]
    fn ranged_neutrals_and_dragons_encode_verified_040d_profiles() {
        let mut world = World::new(9, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        let target = &world.entities[0];
        let mut view = View::default();
        register(&mut view, 99, 55);
        register(&mut view, target.id, 17);
        for (template, expected_profile, expected_opd) in [
            (EntityTemplate::BlitzMiddleSentry, MINION_PROFILE, 42),
            (EntityTemplate::BlitzAllySentry, MINION_PROFILE, 42),
            (EntityTemplate::HfGoldMiner, MINION_PROFILE, 42),
            (EntityTemplate::HfCrystalMiner, MINION_PROFILE, 43),
            (EntityTemplate::Ghostwing, DRAGON_MOUTH_PROFILE, 60),
            (
                EntityTemplate::BlackclawUncaptured,
                DRAGON_MOUTH_PROFILE,
                59,
            ),
            (EntityTemplate::BlackclawCaptured, DRAGON_MOUTH_PROFILE, 59),
        ] {
            let mut neutral = target.clone();
            neutral.id = 99;
            neutral.team = 2;
            neutral.kind = Kind::Neutral;
            neutral.type_id = template.as_raw();
            let got = profile(&neutral, target, 1).expect("ranged neutral projectile profile");
            assert_eq!(got, (expected_profile, 0.0, expected_opd), "{template:?}");
            let shot = Shot {
                sight: Sight::Visible,
                lyra_heavy: None,
                perk_timer: None,
                unlearned_jump_jets: false,
                wire_id: 31_000,
                source: neutral.id,
                target: target.id,
                profile: got.0,
                scalar: got.1,
                operand: got.2,
                projectile: None,
            };
            let msg = shot.project(&view, &|_| true).expect("0x040D message");
            assert!(recordable(&msg), "{template:?} must be recordable");
        }
    }

    #[test]
    fn lyra_heavy_debit_on_same_tick_target_or_attacker_death() {
        use super::super::npc_attack::Profile;
        let mut view = View::default();
        register(&mut view, 1, 17);
        register(&mut view, 2, 18);
        for (dead, target) in [(Some(0), 2), (Some(1), 2), (None, 9000)] {
            let mut world = World::new(1, 6);
            world.use_six_human_roster().unwrap();
            world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
            world.entities[0].type_id = EntityTemplate::Lyra.as_raw();
            let attack = Event::Combat(CombatEvent::Attack {
                source: 1,
                target: 2,
                projectile: None,
            });
            let profile = Profile::read(&world, &attack, false, &[]).unwrap();
            let release = Event::Combat(CombatEvent::LyraProjectile {
                source: 1,
                target,
                projectile: halcyon_sim::ProjectileId::Hero(10),
                heavy: Some(halcyon_sim::LyraHeavyRelease {
                    energy_before: 10.,
                    energy_spent: 10.,
                    cooldown_seconds: 1.2,
                }),
            });
            if let Some(dead) = dead {
                world.entities.set_hp(dead, 0.);
            }
            for play in [None, Some(profile)] {
                let direct = weapon::Direct::read(&world, &release, play, false, &[]).unwrap();
                let muzzle = direct.muzzle;
                let shot = direct.fire(muzzle, &mut ProjectileIds::default());
                let sent = batch(&[shot], &view, |_| true);
                assert_eq!(sent.len(), 1);
                let debit = halcyon_protocol::ResourceChange::read(&sent[0]).unwrap();
                assert_eq!(debit.resource(), halcyon_protocol::ActorResource::Energy);
                assert_eq!((debit.actor, debit.value, debit.set_mode), (1500, -10., 0));
            }
        }
    }

    #[test]
    fn lyra_heavy_debit_reaches_a_seat_that_cannot_see_the_target() {
        let mut view = View::default();
        register(&mut view, 1, 17);
        let shot = Shot {
            sight: Sight::Visible,
            lyra_heavy: Some(halcyon_sim::LyraHeavyRelease {
                energy_before: 200.,
                energy_spent: 40.,
                cooldown_seconds: 1.2,
            }),
            perk_timer: None,
            unlearned_jump_jets: false,
            wire_id: 31_000,
            source: 1,
            target: 2,
            profile: MINION_PROFILE,
            scalar: 0.,
            operand: 42,
            projectile: None,
        };
        let mut out = Vec::new();
        assert!(!shot.append_messages(&view, &|id| id == 1, &mut out));
        let [debit] = out.as_slice() else {
            panic!("expected only the debit: {out:?}");
        };
        let change = halcyon_protocol::ResourceChange::read(debit).unwrap();
        assert_eq!(change.resource(), halcyon_protocol::ActorResource::Energy);
        assert_eq!(
            (change.actor, change.value, change.set_mode),
            (1500, -40., 0)
        );
        out.clear();
        assert!(!shot.append_messages(&view, &|_| false, &mut out));
        assert!(out.is_empty());
        register(&mut view, 2, 18);
        assert!(shot.append_messages(&view, &|_| true, &mut out));
        assert_eq!(out.len(), 3);
        assert_eq!(out[0], change.message());
    }
}
