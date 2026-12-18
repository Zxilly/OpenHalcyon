//! Bad Mojo, Ordained and Fearsome Shade. ARAL 06 #19714..20204. Effects 8 at the two forward
//! attachments are client-local. The four moving children carry the wave.
use super::*;
use crate::replication::messages::movement_point;
use halcyon_data::baptiste::{SHADE_MUZZLES, shade_offsets};
use halcyon_protocol::{
    ActorDeadBody, ActorResource, BuffDefinition as Def, ForcedMove, ForcedMoveMode, MASK_BRUSH,
    MASK_FULL, MASK_HIDDEN, ProjectileAction, ResourceChange, VISIBILITY_BIT_BRUSH,
    VISIBILITY_BIT_NORMAL,
};
use halcyon_sim::ProjectileDefinition;

const REVEAL_SECONDS: f32 = 2.2;
const OWNER_VISIBILITY_TICKS: u64 = 2;
const DEATH_GRACE_TICKS: u64 = 2;
const REMOVE_TICKS: u64 = 2;
const END_HEALTH: f32 = -10_000.;
const DOT_SECONDS: f32 = 0.2;

#[derive(Clone, Debug)]
struct Shade {
    actor: u32,
    slot: u8,
    position: Position,
    zombie: u32,
    source_reveal: u32,
    reveal: u32,
    displacement: u32,
    masks: [u8; 8],
}

#[derive(Clone, Debug)]
pub(super) struct Wave {
    source: u32,
    owner: packets::ChildOwner,
    height: f32,
    team: u8,
    tick: u64,
    speed: f32,
    range: f32,
    direction: [f32; 2],
    facing: [f32; 2],
    shades: Vec<Shade>,
}

use super::packets::grant_effect as grant;

pub(super) fn cast_ordained(source: u32, state: &mut AbilityWireState, out: &mut Vec<Message>) {
    let actor = u32::from(wire_id(source));
    for def in [Def::Revealed, Def::GloballyVisible] {
        out.push(grant(
            actor,
            actor,
            state.alloc_buff(),
            def,
            REVEAL_SECONDS,
            None,
        ));
    }
}

pub(super) fn prison(
    source: u32,
    target: u32,
    instance: u32,
    center: Position,
    seconds: f32,
) -> Message {
    grant(
        target,
        source,
        instance,
        Def::BaptisteBTetherTarget,
        seconds,
        Some([center.x, center.y]),
    )
}

/// The two players gain mutual vision. A structure gains only the
/// target-side application and lane minions gain neither (#5481/7391/8842).
pub(crate) fn mojo_sight(
    out: &mut Vec<Message>,
    source: u32,
    target: u32,
    reveal: u32,
    kind: halcyon_sim::Kind,
) {
    use halcyon_sim::Kind;
    let source = u32::from(wire_id(source));
    let target = u32::from(wire_id(target));
    let first = reveal + u32::from(wire_id(0));
    if kind == Kind::Hero {
        out.push(grant(
            source,
            target,
            first,
            Def::RevealToBestowersTeam,
            1.5,
            None,
        ));
    }
    if matches!(
        kind,
        Kind::Hero | Kind::Tower | Kind::Crystal | Kind::Armory
    ) {
        out.push(grant(
            target,
            source,
            first + 1,
            Def::RevealToBestowersTeam,
            1.5,
            None,
        ));
    }
}

pub(crate) fn impact(out: &mut Vec<Message>, event: &HeroAbilityEvent) {
    match *event {
        // ARAL 06 #9223, #15379, #21862. The extended marker carries
        // the original center. Reveal the two actors before damage.
        HeroAbilityEvent::BaptisteOrdained {
            source,
            target,
            instance,
            reveal,
            center,
            duration,
        } => {
            out.push(prison(
                u32::from(wire_id(source)),
                u32::from(wire_id(target)),
                instance,
                center,
                duration,
            ));
            mojo_sight(out, source, target, reveal, halcyon_sim::Kind::Hero);
        }
        HeroAbilityEvent::BaptisteMojoHit {
            source,
            target,
            instance,
            seconds,
            sends_soul,
            ..
        } => {
            let source = u32::from(wire_id(source));
            let target = u32::from(wire_id(target));
            let first = instance + u32::from(wire_id(0));
            if seconds > 0. {
                out.push(grant(
                    target,
                    source,
                    first,
                    Def::BaptisteACc,
                    seconds,
                    None,
                ));
            }
            if sends_soul {
                out.push(grant(
                    target,
                    source,
                    first + 1,
                    Def::BaptistePerkSoulSender,
                    0.1,
                    None,
                ));
            }
        }
        _ => {}
    }
}

/// Bad Mojo launches the return after 937, ahead of damage to bystanders.
/// Ordained and Shade have no such marker and send it after the HP events.
pub(crate) fn place_fragment(view: &View, impacts: &mut Vec<Message>, message: &Message) -> bool {
    use halcyon_protocol::{Fields, Opcode};
    if !message.is(Opcode::FireProjectile) {
        return false;
    }
    let Ok(Fields::Projectile(ProjectileAction::FireTracked(shot))) = message.fields() else {
        return false;
    };
    if shot.operand != ProjectileDefinition::BaptisteSoulFragment as u16 {
        return false;
    }
    let slot = |actor: u32| {
        actor
            .checked_sub(u32::from(wire_id(0)))
            .and_then(|id| view.slot(id))
    };
    let sender = impacts.iter().rposition(|m| {
        matches!(m.fields(), Ok(Fields::BuffApplication(app))
        if app.prefix.definition==Def::BaptistePerkSoulSender.as_raw()
            && slot(app.prefix.source)==Some(shot.slots[0])
            && slot(app.prefix.target)==Some(shot.slots[1]))
    });
    impacts.insert(sender.map_or(impacts.len(), |i| i + 1), message.clone());
    true
}

pub(in crate::abilities) fn cast(
    source: u32,
    origin: Position,
    state: &mut AbilityWireState,
    batch: &mut Vec<Message>,
) {
    let actor = wire_id(source);
    batch.push(Message::position(actor, origin.x, origin.y));
    batch.push(grant(
        actor.into(),
        actor.into(),
        state.alloc_buff(),
        Def::Revealed,
        REVEAL_SECONDS,
        None,
    ));
}

impl Wave {
    pub(super) fn uses_slot(&self, slot: u8) -> bool {
        self.shades.iter().any(|s| s.slot == slot)
    }

    fn death_tick(&self) -> u64 {
        self.tick + seconds_to_ticks(self.range / self.speed) + DEATH_GRACE_TICKS
    }

    fn at(&self, s: &Shade, elapsed: f32) -> Position {
        let distance = (elapsed * self.speed).min(self.range);
        Position {
            x: s.position.x + self.direction[0] * distance,
            y: s.position.y + self.direction[1] * distance,
        }
    }

    fn declare(&self, world: &World, out: &mut Vec<Message>) {
        let elapsed = world.tick.saturating_sub(self.tick) as f32 / TICK_HZ as f32;
        let source = self.owner.wire;
        let template = CombatChildTemplate::BaptisteZombie;
        for s in &self.shades {
            let p = self.at(s, elapsed);
            out.push(packets::spawn_child_entity(
                template,
                s.actor,
                self.owner,
                s.slot,
                self.team,
                [p.x, self.height, p.y],
                self.facing.into(),
            ));
            out.push(grant(
                s.actor,
                source,
                s.source_reveal,
                Def::Revealed,
                -1.,
                None,
            ));
            if elapsed < REVEAL_SECONDS {
                out.push(grant(
                    s.actor,
                    s.actor,
                    s.reveal,
                    Def::Revealed,
                    REVEAL_SECONDS - elapsed,
                    None,
                ));
            }
            out.push(grant(
                s.actor,
                source,
                s.zombie,
                Def::BaptisteZombie,
                -1.,
                Some(self.direction),
            ));
            let remaining = self.range / self.speed - elapsed;
            if remaining > 0. {
                let end = self.at(s, self.range / self.speed);
                out.push(
                    ForcedMove {
                        actor: s.actor,
                        speed: self.speed,
                        destination: [end.x, self.height, end.y],
                        mode: ForcedMoveMode::Dash,
                    }
                    .message(),
                );
                out.push(Message::position(s.actor as u16, p.x, p.y));
                out.push(grant(
                    s.actor,
                    source,
                    s.displacement,
                    Def::DisplacementLock,
                    remaining,
                    None,
                ));
            }
        }
        for s in self.shades.iter().rev() {
            for (index, &mask) in s.masks.iter().enumerate() {
                out.push(visibility(s.actor, index, mask));
            }
        }
    }

    fn update(
        &mut self,
        world: &World,
        state: &mut AbilityWireState,
        frames: &mut AbilityTickFrames,
    ) -> bool {
        let tick = world.tick;
        let death = self.death_tick();
        let first = &self.shades[0];
        let delivery = TargetedDelivery::DeclaredChild {
            slot: first.slot,
            actor: first.actor,
        };
        let mut batch = Vec::new();
        if tick >= death + REMOVE_TICKS {
            batch.extend(self.shades.iter().map(|s| packets::destroy_entity(s.actor)));
            frames.impact_and_cleanup.push((delivery, batch));
            return false;
        }
        if tick == death {
            for s in &self.shades {
                batch.push(
                    ResourceChange {
                        actor: s.actor,
                        value: END_HEALTH,
                        index: ActorResource::Hp.raw(),
                        set_mode: 1,
                        flags: [1, 0],
                    }
                    .message(),
                );
            }
            for s in &self.shades {
                batch.push(Message::actor_death(s.actor, u32::MAX));
                batch.push(grant(
                    s.actor,
                    s.actor,
                    state.alloc_buff(),
                    Def::Revealed,
                    REVEAL_SECONDS,
                    None,
                ));
                batch.push(ActorDeadBody { actor: s.actor }.encode_padded());
            }
        } else if tick < death && tick >= self.tick + OWNER_VISIBILITY_TICKS {
            let elapsed = (tick - self.tick) as f32 / TICK_HZ as f32;
            for i in (0..self.shades.len()).rev() {
                let position = self.at(&self.shades[i], elapsed);
                let masks = visibility_masks(world, self.team, position, tick - self.tick);
                let s = &mut self.shades[i];
                for (index, new) in masks.into_iter().enumerate() {
                    if new != s.masks[index] {
                        batch.push(visibility(s.actor, index, new));
                        s.masks[index] = new;
                    }
                }
            }
        }
        if !batch.is_empty() {
            frames.impact_and_cleanup.push((delivery, batch));
        }
        true
    }
}

fn visibility(actor: u32, index: usize, mask: u8) -> Message {
    Message::actor_visibility(actor, index as u8, VISIBILITY_BIT_NORMAL, [mask, 0])
}

fn visibility_masks(world: &World, team: u8, p: Position, age: u64) -> [u8; 8] {
    let mut masks = [if age <= seconds_to_ticks(REVEAL_SECONDS) {
        VISIBILITY_BIT_BRUSH
    } else {
        MASK_HIDDEN
    }; 8];
    if age >= OWNER_VISIBILITY_TICKS {
        masks[usize::from(team + 1)] = MASK_FULL;
    }
    let enemy = 1 - team;
    if world.sees_position(enemy, p) {
        masks[usize::from(enemy + 1)] = MASK_BRUSH;
    }
    masks
}

pub(super) fn launch(
    world: &World,
    state: &mut AbilityWireState,
    frames: &mut AbilityTickFrames,
    seats: &[Seat],
    views: &[View],
    scope: ProjectileScope,
    event: &CombatEvent,
) {
    let CombatEvent::ProjectileSpawned {
        source,
        kind:
            ProjectileLaunchKind::Directed {
                origin,
                direction,
                speed,
                range,
            },
        ..
    } = *event
    else {
        return;
    };
    let Some(i) = world.entities.gameplay_index(source) else {
        return;
    };
    if !(speed.is_finite() && speed > 0. && range.is_finite() && range > 0.) {
        return;
    }
    let team = world.entities[i].team;
    let facing = direction;
    let height = movement_point(world, origin)[1];
    for name in SHADE_MUZZLES {
        let shot = PendingProjectileFire {
            source,
            proj_id: state.projectile_ids.allocate(),
            profile_word: fnv1a_32_const(name),
            baron_tube_instance: None,
            operand: ProjectileDefinition::BaptisteFearsomeShade as u16,
            payload: PendingProjectilePayload::Oriented {
                origin,
                height,
                facing,
                direction,
            },
        };
        emit_projected_projectile(frames, views, seats, world, scope, shot);
    }
    let mut shades = Vec::<Shade>::new();
    for [x, z] in shade_offsets(facing, world.baptiste_army(source)) {
        let Some(slot) = state.alloc_child_slot() else {
            break;
        };
        let position = Position {
            x: origin.x + x,
            y: origin.y + z,
        };
        if shades.iter().any(|s| s.slot == slot) {
            break;
        }
        shades.push(Shade {
            actor: state.alloc_child_actor(),
            slot,
            position,
            zombie: state.alloc_buff(),
            source_reveal: state.alloc_buff(),
            reveal: state.alloc_buff(),
            displacement: state.alloc_buff(),
            masks: visibility_masks(world, team, position, 0),
        });
    }
    if shades.is_empty() {
        return;
    }
    let wave = Wave {
        source,
        owner: packets::ChildOwner::declared(views, source),
        height,
        team,
        tick: world.tick,
        speed,
        range,
        direction,
        facing,
        shades,
    };
    let mut batch = Vec::new();
    wave.declare(world, &mut batch);
    frames
        .cast_and_launch
        .push((TargetedDelivery::AllDeclared { actor: source }, batch));
    state.shades.push(wave);
}

pub(super) fn advance(world: &World, state: &mut AbilityWireState, frames: &mut AbilityTickFrames) {
    if !state.shades.is_empty() {
        let mut waves = std::mem::take(&mut state.shades);
        waves.retain_mut(|w| w.update(world, state, frames));
        state.shades = waves;
    }
}

impl AbilityWireState {
    pub(crate) fn resume_shades(&self, world: &World, view: &View, out: &mut Vec<Message>) {
        for wave in &self.shades {
            if world.tick < wave.death_tick() && view.knows(wave.source) {
                wave.declare(world, out);
            }
        }
    }
}

pub(crate) fn contact(
    out: &mut Vec<Message>,
    source: u32,
    target: u32,
    instance: u32,
    direction: [f32; 2],
    seconds: f32,
    first: bool,
) {
    let (actor, owner) = (u32::from(wire_id(target)), u32::from(wire_id(source)));
    let id = instance + u32::from(wire_id(0));
    out.push(grant(
        actor,
        owner,
        id,
        Def::BaptisteUltimateCc,
        seconds,
        Some(direction),
    ));
    out.push(grant(
        actor,
        owner,
        id + 1,
        Def::BaptisteUltimateDot,
        DOT_SECONDS,
        None,
    ));
    if first {
        out.push(grant(
            actor,
            owner,
            id + 2,
            Def::RevealToBestowersTeam,
            1.5,
            None,
        ));
    }
}
