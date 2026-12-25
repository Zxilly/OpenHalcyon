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
    ActorResource, BuffApplication, BuffExtras, BuffPrefix, Fields, ForcedMoveMode, ImpactBody,
    Opcode, ProjectileAction, ResourceChange,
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

/// Returns `true` if any message in `messages` interacts with `target`'s shield
/// pool (`resource`), so hoisting a `0x041D` shield delta earlier across
/// `messages` would violate client wire causality:
/// - a `0x041E HealthImpact` damage (`operand < 0.0`) on `target` would absorb
///   the hoisted shield on the client when the server did not;
/// - a `0x0430 ActorDeath` on `target` would zero the hoisted shield;
/// - another `0x041D ModifyActorResource` on `(target, resource)` could be
///   reordered around an absolute set or clamp boundary.
pub(super) fn crosses_shield_dependency(
    messages: &[Message],
    target: u32,
    resource: ActorResource,
) -> bool {
    messages.iter().any(|m| match m.known_opcode() {
        Some(Opcode::HealthImpact) => ImpactBody::read_body(&m.body)
            .is_ok_and(|impact| impact.target == target && impact.operand < 0.0),
        Some(Opcode::ActorDeath) => {
            matches!(m.fields(), Ok(Fields::ActorDeath { victim, .. }) if victim == target)
        }
        Some(Opcode::ModifyActorResource) => {
            ResourceChange::read(m).is_some_and(|r| r.actor == target && r.resource() == resource)
        }
        _ => false,
    })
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
            let is_fortified_grant = |m: &Message| {
                ResourceChange::read(m).is_some_and(|d| {
                    d.actor == target
                        && d.index == ActorResource::FortifiedHealth.raw()
                        && d.value > 0.
                        && d.set_mode == 0
                })
            };
            if let Some(launch_at) = frame
                .phase3_cast_launch
                .iter()
                .position(|m| start.matches(m))
            {
                if let Some(i) = frame.phase3_cast_launch.iter().position(is_fortified_grant) {
                    let (lo, hi) = if i < launch_at {
                        (i + 1, launch_at)
                    } else {
                        (launch_at, i)
                    };
                    if !crosses_shield_dependency(
                        &frame.phase3_cast_launch[lo..hi],
                        target,
                        ActorResource::FortifiedHealth,
                    ) {
                        buffs.push(frame.phase3_cast_launch.remove(i));
                    }
                } else if let Some(i) = frame
                    .phase4_impacts_health
                    .iter()
                    .position(is_fortified_grant)
                    && !crosses_shield_dependency(
                        &frame.phase3_cast_launch[launch_at..],
                        target,
                        ActorResource::FortifiedHealth,
                    )
                    && !crosses_shield_dependency(
                        &frame.phase4_impacts_health[..i],
                        target,
                        ActorResource::FortifiedHealth,
                    )
                {
                    buffs.push(frame.phase4_impacts_health.remove(i));
                }
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replication::SeatTickFrame;
    use halcyon_protocol::HealthImpactType;

    fn rose_start(source: u32, projectile: u32) -> Start {
        let actor = u32::from(wire_id(source));
        Start {
            source,
            projectile,
            origin: Position { x: 1.0, y: 2.0 },
            kind: Kind::RoseOffensive,
            marker: marker(Kind::RoseOffensive, actor, 1001, 0.75),
        }
    }

    fn tracked_launch(projectile: u32) -> Message {
        packets::fire_tracked(
            projectile,
            PROFILE,
            Kind::RoseOffensive as u16,
            [16; 3],
            0.0,
        )
        .expect("tracked RoseOffensive launch")
    }

    fn fortified_delta(actor: u32, value: f32) -> Message {
        ResourceChange {
            actor,
            value,
            index: ActorResource::FortifiedHealth.raw(),
            set_mode: 0,
            flags: [1, 0],
        }
        .message()
    }

    fn damage_impact(target: u32, source: u32, operand: f32) -> Message {
        Message::health_impact(
            target,
            source,
            operand,
            5,
            HealthImpactType::Weapon.raw(),
            0,
        )
    }

    #[test]
    fn rose_offensive_does_not_hoist_fortified_health_before_same_tick_damage() {
        let source = 3; // wire actor 1502 (Blackfeather in Blitz match 2)
        let actor = u32::from(wire_id(source));
        let start = rose_start(source, 77);
        let mut tick_frames = AbilityTickFrames::default();
        tick_frames.dash_starts.push(start);

        let block_debuffs =
            packets::grant_effect(actor, actor, 1002, BuffDefinition::BlockDebuffs, 0.75, None);
        let fort_grant = fortified_delta(actor, 175.0);
        let hit_a = damage_impact(actor, 1503, -129.732);
        let hit_b = damage_impact(actor, 1503, -126.653);

        let mut frame = SeatTickFrame::default();
        frame.phase3_cast_launch.push(tracked_launch(77));
        frame.phase3_cast_launch.push(block_debuffs.clone());
        frame.phase4_impacts_health.push(hit_a.clone());
        frame.phase4_impacts_health.push(hit_b.clone());
        frame.phase4_impacts_health.push(fort_grant.clone());

        tick_frames.place_dash_projectiles(std::slice::from_mut(&mut frame));

        // The fortified grant must remain in phase4 after the pre-cast hits,
        // never hoisted into phase3 before them.
        assert!(
            !frame.phase3_cast_launch.contains(&fort_grant),
            "fortified grant must not be hoisted ahead of pre-cast 0x041E damage"
        );
        assert_eq!(frame.phase4_impacts_health, vec![hit_a, hit_b, fort_grant]);
        assert!(frame.phase3_cast_launch.contains(&block_debuffs));
    }

    #[test]
    fn rose_offensive_hoists_fortified_health_when_no_prior_damage_on_caster() {
        let source = 3;
        let actor = u32::from(wire_id(source));
        let start = rose_start(source, 78);
        let mut tick_frames = AbilityTickFrames::default();
        tick_frames.dash_starts.push(start);

        let block_debuffs =
            packets::grant_effect(actor, actor, 1003, BuffDefinition::BlockDebuffs, 0.75, None);
        let fort_grant = fortified_delta(actor, 175.0);
        let other_hit = damage_impact(1503, 1500, -90.0);
        let self_heal = damage_impact(actor, actor, 45.0);
        let post_cast_hit = damage_impact(actor, 1503, -80.0);

        let mut frame = SeatTickFrame::default();
        frame.phase3_cast_launch.push(tracked_launch(78));
        frame.phase3_cast_launch.push(block_debuffs.clone());
        frame.phase4_impacts_health.push(other_hit.clone());
        frame.phase4_impacts_health.push(self_heal.clone());
        frame.phase4_impacts_health.push(fort_grant.clone());
        frame.phase4_impacts_health.push(post_cast_hit.clone());

        tick_frames.place_dash_projectiles(std::slice::from_mut(&mut frame));

        let fort_pos = frame
            .phase3_cast_launch
            .iter()
            .position(|m| m == &fort_grant)
            .expect("fortified grant should hoist into phase3");
        let block_pos = frame
            .phase3_cast_launch
            .iter()
            .position(|m| m == &block_debuffs)
            .expect("BlockDebuffs should stay in phase3");
        assert!(fort_pos < block_pos);
        assert_eq!(
            frame.phase4_impacts_health,
            vec![other_hit, self_heal, post_cast_hit]
        );
    }

    #[test]
    fn crosses_shield_dependency_blocks_death_and_same_resource_deltas() {
        let actor = 1502;
        let death = Message::actor_death(actor, 1503);
        let expiry = fortified_delta(actor, -40.0);
        let other_barrier = ResourceChange {
            actor,
            value: 90.0,
            index: ActorResource::Barrier.raw(),
            set_mode: 0,
            flags: [1, 0],
        }
        .message();
        assert!(crosses_shield_dependency(
            &[death],
            actor,
            ActorResource::FortifiedHealth
        ));
        assert!(crosses_shield_dependency(
            &[expiry],
            actor,
            ActorResource::FortifiedHealth
        ));
        assert!(!crosses_shield_dependency(
            &[other_barrier],
            actor,
            ActorResource::FortifiedHealth
        ));
    }
}
