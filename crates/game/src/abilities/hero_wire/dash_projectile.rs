//! Movements with a tracked projectile. In ARAL 01/02/04/08 the three
//! 040D slots name the moving actor, including on the far side of fog.
//! The player gets exactly one 0410 for a witnessed launch.
use super::{
    AbilityTickFrames, AbilityWireState, BuffDefinition, Event, HeroAbilityEvent, Message,
    PendingProjectileFire, PendingProjectilePayload, Position, ProjectileAudience, ProjectileScope,
    Seat, View, World, emit_projected_projectile, packets, seconds_to_ticks, wire_id,
};
use crate::replication::messages::movement_point;
use halcyon_protocol::{
    ActorResource, BuffApplication, BuffExtras, BuffPrefix, Fields, ForcedMoveMode, Opcode,
    ProjectileAction, ResourceChange,
};
use halcyon_sim::DashProjectile as Kind;

const PROFILE: u32 = 0x3e32_70a0;

pub(super) struct Active {
    source: u32,
    projectile: u32,
    audience: ProjectileAudience,
    expires: u64,
    origin: Position,
    kind: Kind,
}

#[derive(Clone, Debug)]
pub(super) struct Start {
    source: u32,
    projectile: u32,
    origin: Position,
    kind: Kind,
    marker: Message,
}

fn timing(kind: Kind) -> (f32, f32) {
    // The self projectile status can outlive the visual. These intervals
    // are measured separately from the gameplay dash and movement lock.
    match kind {
        Kind::RoseOffensive => (0.75, 0.7),
        Kind::Rollout => (0.6, 0.5),
        Kind::InaraRush | Kind::Twister => (0.4, 0.3),
        Kind::AmaelForward => (0.6, 0.5),
        Kind::AmaelClothesline => (0.5, 0.4),
    }
}

fn marker(kind: Kind, actor: u32, instance: u32, duration: f32) -> Message {
    if kind == Kind::Rollout {
        return packets::grant_effect(
            actor,
            actor,
            instance,
            BuffDefinition::LanceRolloutProjectile,
            duration,
            None,
        );
    }
    BuffApplication {
        prefix: BuffPrefix {
            target: actor,
            source: actor,
            instance,
            definition: BuffDefinition::SelfProjectile.as_raw(),
            duration_bits: BuffPrefix::truncated_duration_bits(duration),
        },
        extras: Some(BuffExtras {
            stacks: 1,
            words: [0, 0, kind as u32, 0],
        }),
        suffix: &[],
    }
    .to_message()
    .expect("tracked self projectile")
}

pub(super) fn collect(
    world: &World,
    state: &mut AbilityWireState,
    events: &[Event],
    views: &[View],
    seats: &[Seat],
    scope: ProjectileScope,
    frames: &mut AbilityTickFrames,
) {
    for active in state
        .dash_projectiles
        .extract_if(.., |flight| world.tick >= flight.expires)
    {
        let position = world
            .entities
            .gameplay_index(active.source)
            .map_or(active.origin, |i| {
                if active.kind == Kind::Rollout
                    && world.entities.hp(i) > 0.
                    && let Some(end) = world.pending_rollout_landing(active.source)
                {
                    end
                } else {
                    world.entities.position(i)
                }
            });
        if let Some(message) = packets::detonate_projectile(
            active.projectile,
            position,
            world
                .dash_height(position)
                .unwrap_or_else(|| movement_point(world, position)[1]),
            0,
        ) {
            active
                .audience
                .finish(seats, frames, active.source, None, message);
        }
    }
    for event in events {
        let Event::HeroAbility(HeroAbilityEvent::DashProjectile {
            source,
            kind,
            origin,
        }) = *event
        else {
            continue;
        };
        let projectile = state.projectile_ids.allocate();
        let (duration, flight) = timing(kind);
        let start = Start {
            source,
            projectile,
            origin,
            kind,
            marker: marker(kind, wire_id(source).into(), state.alloc_buff(), duration),
        };
        let audience = emit_projected_projectile(
            frames,
            views,
            seats,
            world,
            scope,
            PendingProjectileFire {
                source,
                proj_id: projectile,
                profile_word: PROFILE,
                baron_tube_instance: None,
                operand: kind as u16,
                payload: PendingProjectilePayload::Tracked {
                    origin_actor: None,
                    target_id: None,
                    speed: 0.,
                },
            },
        );
        frames.dash_starts.push(start);
        state.dash_projectiles.push(Active {
            source,
            projectile,
            origin,
            audience,
            kind,
            expires: world.tick + seconds_to_ticks(flight),
        });
    }
}

impl Start {
    fn matches(&self, message: &Message) -> bool {
        message.is(Opcode::FireProjectile)
            && matches!(message.fields(), Ok(Fields::Projectile(ProjectileAction::FireTracked(p))) if p.projectile==self.projectile)
    }
}

fn launch_grants(frame: &mut crate::replication::SeatTickFrame, start: &Start) -> Vec<Message> {
    let actor = wire_id(start.source);
    let target = u32::from(actor);
    let grants = |m: &Message, kind: BuffDefinition| {
        matches!(m.fields(), Ok(Fields::BuffApplication(g))
        if g.prefix.target==target && g.prefix.source==target && g.prefix.definition==kind.as_raw())
    };
    let take = |frame: &mut crate::replication::SeatTickFrame,
                predicate: &dyn Fn(&Message) -> bool| {
        for part in [
            &mut frame.phase3_cast_launch,
            &mut frame.phase4_impacts_health,
        ] {
            if let Some(i) = part.iter().position(predicate) {
                return Some(part.remove(i));
            }
        }
        None
    };
    let mut buffs = Vec::new();
    let definitions: &[BuffDefinition] = match start.kind {
        Kind::RoseOffensive => {
            let anchor = Message::position(actor, start.origin.x, start.origin.y);
            buffs.push(take(frame, &|m| m == &anchor).unwrap_or(anchor));
            &[
                BuffDefinition::Revealed,
                BuffDefinition::BlackfeatherUltBonusDefense,
                BuffDefinition::BlockDebuffs,
            ]
        }
        // b98d3255 #18320..23: 752 immediately precedes 759 even
        // when this tick also contains grants for another caster.
        Kind::Rollout => &[BuffDefinition::LanceStaminaPause],
        Kind::AmaelClothesline | Kind::AmaelForward => &[
            BuffDefinition::AmaelEmpowerMeter,
            BuffDefinition::AmaelPowerPoseDamage,
            BuffDefinition::AmaelPowerReady,
        ],
        _ => return buffs,
    };
    for &def in definitions {
        if def == BuffDefinition::BlockDebuffs {
            buffs.extend(take(frame, &|m| {
                ResourceChange::read(m).is_some_and(|d| {
                    d.actor == target
                        && d.index == ActorResource::FortifiedHealth.raw()
                        && d.value > 0.
                        && d.set_mode == 0
                })
            }));
        }
        if let Some(grant) = take(frame, &|m| grants(m, def)) {
            buffs.push(grant);
            if def == BuffDefinition::AmaelPowerPoseDamage {
                let bonus = super::amael::power_delta(target, true);
                buffs.extend(take(frame, &|m| m == &bonus));
            }
        }
    }
    buffs
}

impl AbilityTickFrames {
    pub(super) fn dash_marker(&self, launch: &Message) -> Option<Message> {
        self.dash_starts
            .iter()
            .find(|s| s.matches(launch))
            .map(|s| s.marker.clone())
    }

    pub(crate) fn place_dash_projectiles(&self, frames: &mut [crate::replication::SeatTickFrame]) {
        for start in &self.dash_starts {
            let actor = wire_id(start.source);
            for frame in &mut *frames {
                if !frame.phase3_cast_launch.iter().any(|m| start.matches(m)) {
                    continue;
                }
                let buffs = launch_grants(frame, start);
                let actions = &mut frame.phase3_cast_launch;
                let at = actions
                    .iter()
                    .position(|m| start.matches(m))
                    .expect("kept tracked projectile");
                let mut batch = Vec::with_capacity(4 + buffs.len());
                let amael = matches!(start.kind, Kind::AmaelClothesline | Kind::AmaelForward);
                if !amael {
                    batch.extend(buffs.iter().cloned());
                }
                batch.push(start.marker.clone());
                batch.push(actions.remove(at));
                let moves = &mut frame.phase2_movement;
                if let Some(index) = moves.iter().position(|m| {
                    m.forced_move().is_some_and(|dash| {
                        dash.actor == u32::from(actor) && dash.mode == ForcedMoveMode::Dash
                    })
                }) {
                    batch.push(moves.remove(index));
                    batch.push(Message::position(actor, start.origin.x, start.origin.y));
                }
                if amael {
                    batch.extend(buffs);
                }
                actions.splice(at..at, batch);
            }
        }
    }
}
