use super::{
    BuffStatKind, DamageKind, HeroKitContext, HomingImpact, KitEffect, KitEffectKind,
    PrimitiveEffect, ProjectileImpact, ValueSpec, ZoneKind, clamp_map_pos, dir_between, marks,
    point_to_segment_dist, seconds_to_ticks, slot_from_idx,
};
use crate::combat::persistent_spells::{Phase, TimedSpell};
use crate::combat::{AbilitySlot, CastTarget};
use crate::ecs::progression::PendingDefeats;
use crate::ecs::score::DamageSchool;
use crate::heroes::native::{magnus, vox};
use crate::heroes::talents::TalentSpecial;
use crate::{Event, Kind, Position, Room, TICK_HZ};
use halcyon_data::EntityTemplate;

pub(crate) const SKYE_BARRAGE_RADIUS: f32 = 1.3;
pub(crate) const MOONCLOAK_RADIUS: f32 = 200.0;
pub(crate) const TRIPWIRE_HIT_RADIUS: f32 = 0.9;
const PROJECTILE_HIT_PADDING: f32 = 0.55;
const PROJECTILE_GOAL_TOLERANCE: f32 = 0.05;
/// More than any hero walks in one tick.
const DEVOUR_SNAP_DISTANCE: f32 = 1.0;

impl ProjectileImpact {
    fn arrived(self, point: Position, goal: Position) -> bool {
        match self {
            // A swept actor remains at its endpoint after the projectile
            // goes away. Position::advance returns the exact goal on its
            // final step, including a last short sweep.
            Self::IshtarBlade { .. } => point == goal,
            _ => point.dist(goal) <= PROJECTILE_GOAL_TOLERANCE,
        }
    }
}

/// Distance along a Forward Barrage shot to first contact. A grazing unit
/// can be closer to the origin but get hit later than one on the centerline.
pub(crate) fn skye_barrage_contact(origin: Position, end: Position, center: Position) -> f32 {
    first_contact(
        origin,
        end,
        center,
        SKYE_BARRAGE_RADIUS + PROJECTILE_HIT_PADDING,
    )
}

pub(crate) fn first_contact(origin: Position, end: Position, center: Position, radius: f32) -> f32 {
    if point_to_segment_dist(center, origin, end) > radius {
        return f32::INFINITY;
    }
    let (dx, dy) = dir_between(origin, end);
    let (x, y) = (center.x - origin.x, center.y - origin.y);
    let along = x * dx + y * dy;
    let across = x * dy - y * dx;
    (along - (radius * radius - across * across).max(0.).sqrt()).max(0.)
}

impl TimedSpell for KitEffect {
    fn phase(&self, tick: u64) -> Phase {
        match self.kind {
            KitEffectKind::OverTime(effect) if effect.samples_movement(tick) => {
                Phase::AfterMovement
            }
            _ => Phase::CastOrder,
        }
    }

    fn expired_before_step(&self, tick: u64) -> bool {
        match &self.kind {
            KitEffectKind::SkaarfGoop(pool) => tick >= pool.end_tick,
            KitEffectKind::OverTime(effect) => tick > effect.end(),
            KitEffectKind::Gauntlet(field) => tick >= field.end,
            KitEffectKind::Bloodsong(spell) => tick > spell.end,
            KitEffectKind::GroundZone { end_tick, .. }
            | KitEffectKind::RupturedGround { end_tick, .. }
            | KitEffectKind::TrapZone { end_tick, .. }
            | KitEffectKind::YlvaDetonation { end_tick, .. }
            | KitEffectKind::SegmentBarrier { end_tick, .. }
            | KitEffectKind::ChannelBeam { end_tick, .. }
            | KitEffectKind::SummonPet(super::summon::Active { end_tick, .. })
            | KitEffectKind::Tether { end_tick, .. }
            | KitEffectKind::Attachment { end_tick, .. }
            | KitEffectKind::PetalSeed { end_tick, .. }
            | KitEffectKind::LyraPortal { end_tick, .. }
            | KitEffectKind::SkyeVolley { end_tick, .. }
            | KitEffectKind::RoseTrail { end_tick, .. } => tick > *end_tick,
            KitEffectKind::DelayedBlast { .. }
            | KitEffectKind::AlphaExplosion(_)
            | KitEffectKind::Alpha(_)
            | KitEffectKind::CelesteBlast { .. }
            | KitEffectKind::TwistedStroke { .. }
            | KitEffectKind::LanceWallStun { .. }
            | KitEffectKind::BaptisteOrdained { .. }
            | KitEffectKind::Homing { .. }
            | KitEffectKind::ScheduledProjectile { .. }
            | KitEffectKind::FixedDash(_)
            | KitEffectKind::WarhawkAim { .. }
            | KitEffectKind::WarhawkWarning { .. }
            | KitEffectKind::ViolaDrowsy { .. }
            | KitEffectKind::LorelaiWaterwall { .. }
            | KitEffectKind::VaryaChain { .. }
            | KitEffectKind::VaryaStrike { .. }
            | KitEffectKind::Valkyrie { .. }
            | KitEffectKind::MagnusOblivion { .. }
            | KitEffectKind::VoxSonicZoomVolley { .. }
            | KitEffectKind::VoxPulse { .. }
            | KitEffectKind::VoxZoomFollowup { .. }
            | KitEffectKind::Projectile { .. }
            | KitEffectKind::KestrelGlimmerArrow { .. }
            | KitEffectKind::PhinnHook { .. }
            | KitEffectKind::DashMotion { .. } => false,
        }
    }

    fn begin_impact(&mut self) -> Self {
        self.clone()
    }

    fn advance(
        &mut self,
        _: bevy_ecs::entity::Entity,
        world: &mut Room<'_>,
        events: &mut Vec<Event>,
    ) -> bool {
        if let KitEffectKind::Homing {
            target,
            speed_per_tick,
            impact,
        } = self.kind
        {
            return self.advance_homing(world, events, target, speed_per_tick, impact);
        }
        let mut pending = PendingDefeats::default();
        let keep = match self.projectile {
            Some(id) => self.advance_projectile(world, events, id, &mut pending),
            None => self.advance_effect(world, events, &mut pending),
        };
        // Resolve a committed group once, after any projectile stop.
        pending.finish(world, events);
        keep
    }
}

impl KitEffect {
    fn advance_projectile(
        &mut self,
        world: &mut Room<'_>,
        events: &mut Vec<Event>,
        id: crate::ProjectileId,
        pending: &mut PendingDefeats,
    ) -> bool {
        let source = self.owner_id;
        let reason = if world.winner.is_some() {
            crate::ProjectileEnd::MatchEnded
        } else if !world.index(source).is_some_and(|i| {
            // #40463 kills Skye after the second launch. Both missiles
            // still land (#40615, #40646). Only pending shots are lost.
            world.entities.hp(i) > 0.
                || matches!(
                    self.kind,
                    KitEffectKind::Projectile {
                        impact: ProjectileImpact::CelesteSolarStar { .. },
                        ..
                    }
                )
                || (world.entities[i].type_id == EntityTemplate::Skye.as_raw()
                    && matches!(self.kind,KitEffectKind::DelayedBlast{ability_slot,..}
                        if ability_slot==AbilitySlot::B.idx() as u8))
        }) {
            crate::ProjectileEnd::SourceLost
        } else if world.resolve_projectile(id, events, |world, events| {
            self.advance_effect(world, events, pending)
        }) {
            return true;
        } else {
            crate::ProjectileEnd::Arrived
        };
        events.push(
            crate::CombatEvent::ProjectileEnded {
                projectile: id,
                source,
                target: self.stop_target(world),
                position: Some(self.position),
                reason,
            }
            .into(),
        );
        false
    }

    fn stop_target(&self, world: &Room<'_>) -> Option<u32> {
        match &self.kind {
            KitEffectKind::Projectile {
                impact: ProjectileImpact::AcesHigh { .. },
                hit_actors,
                ..
            } => hit_actors.last().copied().filter(|id| {
                world
                    .index(*id)
                    .is_some_and(|i| world.entities[i].kind == Kind::Hero)
            }),
            KitEffectKind::Projectile {
                impact: ProjectileImpact::SkaarfSpitfire { .. },
                hit_actors,
                ..
            } => hit_actors.last().copied().filter(|id| {
                world.index(*id).is_some_and(|i| {
                    matches!(
                        world.entities[i].kind,
                        Kind::Hero | Kind::Tower | Kind::Armory | Kind::Crystal
                    )
                })
            }),
            KitEffectKind::Projectile {
                impact:
                    ProjectileImpact::CaineTripleTap { .. }
                    | ProjectileImpact::PrimeDirective { .. }
                    | ProjectileImpact::MagnusAral { .. }
                    | ProjectileImpact::KarasWind { .. }
                    | ProjectileImpact::CelesteSolarStar { .. }
                    | ProjectileImpact::BaptisteBadMojo { .. }
                    | ProjectileImpact::VaryaSpear { .. },
                hit_actors,
                ..
            } => hit_actors.first().copied(),
            _ => None,
        }
    }

    fn advance_homing(
        &mut self,
        world: &mut Room<'_>,
        events: &mut Vec<Event>,
        target: u32,
        speed_per_tick: f32,
        impact: HomingImpact,
    ) -> bool {
        use crate::ProjectileEnd;
        let projectile = self.projectile.expect("homing effect has a projectile");
        let owner = world
            .index(self.owner_id)
            .filter(|&i| world.entities.hp(i) > 0.0);
        let victim = world
            .index(target)
            .filter(|&i| world.entities.hp(i) > 0.0 && !world.is_untargetable(i));
        let mut impact_actor = target;
        let reason = match (world.winner, owner, victim) {
            (Some(_), _, _) => ProjectileEnd::MatchEnded,
            (_, None, _) => ProjectileEnd::SourceLost,
            (_, _, None) => ProjectileEnd::TargetLost,
            (None, Some(owner), Some(victim)) => {
                let destination = world.entities.position(victim);
                let previous = self.position;
                self.position = previous.advance(destination, speed_per_tick);
                let intercept = if matches!(impact, HomingImpact::KineticChargedBlast { .. }) {
                    world
                        .entities
                        .iter()
                        .enumerate()
                        .filter(|&(i, actor)| {
                            i != victim
                                && actor.team != self.team
                                && (matches!(
                                    actor.kind,
                                    Kind::Hero | Kind::Tower | Kind::Armory | Kind::Crystal
                                ) || matches!(
                                    EntityTemplate::from_raw(actor.type_id),
                                    Some(
                                        EntityTemplate::Ghostwing
                                            | EntityTemplate::BlackclawUncaptured
                                            | EntityTemplate::KrakenJungle
                                            | EntityTemplate::HfKrakenJungle
                                    )
                                ))
                                && world.entities.hp(i) > 0.0
                                && !world.is_untargetable(i)
                        })
                        .filter(|&(i, _)| {
                            point_to_segment_dist(
                                world.entities.position(i),
                                previous,
                                self.position,
                            ) <= 0.75
                        })
                        .min_by(|&(a, _), &(b, _)| {
                            world
                                .entities
                                .position(a)
                                .dist(previous)
                                .total_cmp(&world.entities.position(b).dist(previous))
                        })
                        .map(|(i, _)| i)
                } else {
                    None
                };
                let contact = match impact {
                    HomingImpact::Brew(flight) => flight.contact_distance(),
                    _ => 1e-5,
                };
                if intercept.is_none() && self.position.dist(destination) > contact {
                    return true;
                }
                let victim = intercept.unwrap_or(victim);
                impact_actor = world.entities[victim].id;
                if intercept.is_some() {
                    self.position = world.entities.position(victim);
                }
                world.resolve_projectile(projectile, events, |world, events| {
                    let mut ctx = HeroKitContext::new(world, events, owner);
                    match impact {
                        HomingImpact::VoxBolt { damage, echo } => {
                            vox::bolt(&mut ctx, victim, damage, echo);
                        }
                        HomingImpact::VoxZoom { damage, scale } => {
                            ctx.deal_damage_with_effect(
                                victim,
                                damage,
                                DamageSchool::Weapon,
                                0.,
                                true,
                                crate::ImpactEffect::VoxZoomWeapon,
                            );
                            vox::attack(&mut ctx, victim, Some(scale));
                        }
                        HomingImpact::VoxSonicZoom { damage } => {
                            crate::heroes::kits::vox_resonance_bounce(&mut ctx, victim);
                            ctx.deal_damage(victim, damage, DamageSchool::Weapon, 0.0, true);
                        }
                        HomingImpact::MagnusSecondaryMissile { damage }
                            if ctx.room.is_aral_lane() =>
                        {
                            let scale = if ctx.room.entities[victim].kind == Kind::Minion {
                                0.5
                            } else {
                                1.
                            };
                            magnus::contact(
                                &mut ctx,
                                victim,
                                crate::MagnusTrigger::Spread,
                                damage * scale,
                                0,
                            );
                        }
                        HomingImpact::MagnusSecondaryMissile { damage } => {
                            ctx.deal_damage(victim, damage, DamageSchool::Crystal, 0.0, false);
                            crate::heroes::kits::magnus_apply_mark(&mut ctx, victim);
                        }
                        HomingImpact::VoxResonance { damage } => {
                            crate::heroes::kits::vox_resonance_impact(&mut ctx, victim, damage);
                        }
                        HomingImpact::Strike {
                            contact,
                            effect,
                            slow,
                        } => contact.apply(&mut ctx, victim, effect, slow),
                        HomingImpact::Brew(flight) => flight.arrive(&mut ctx, victim),
                        HomingImpact::RingoHellfire {
                            interval,
                            impact,
                            burn,
                            radius,
                            duration,
                        } => {
                            crate::heroes::kits::ringo_hellfire_impact(
                                &mut ctx, victim, impact, burn, radius, duration, interval,
                            );
                        }
                        HomingImpact::RingoSpikedBrew { damage } => {
                            ctx.deal_damage(victim, damage, DamageSchool::Crystal, 1.0, false);
                        }
                        HomingImpact::BasicBonus { damage } => {
                            ctx.deal_damage(victim, damage, DamageSchool::Weapon, 0.0, false);
                        }
                        HomingImpact::KineticChargedBlast { damage } => {
                            ctx.deal_damage(victim, damage, DamageSchool::Crystal, 0.0, false);
                        }
                        HomingImpact::SawMadCannon { damage, radius } => {
                            let center = ctx.room.entities.position(victim);
                            for j in ctx.enemies_in_radius(center, radius, false) {
                                ctx.deal_damage(j, damage, DamageSchool::Crystal, 0.0, false);
                            }
                        }
                        HomingImpact::BaptisteSoul => {
                            crate::heroes::kits::baptiste::collect(&mut ctx)
                        }
                        HomingImpact::VisualOnly => {}
                    }
                });
                ProjectileEnd::Arrived
            }
        };
        events.push(
            crate::CombatEvent::ProjectileEnded {
                projectile,
                source: self.owner_id,
                target: Some(impact_actor),
                position: Some(self.position),
                reason,
            }
            .into(),
        );
        false
    }

    fn advance_effect(
        &mut self,
        world: &mut Room<'_>,
        events: &mut Vec<Event>,
        pending: &mut PendingDefeats,
    ) -> bool {
        let Some(owner_idx) = world.index(self.owner_id) else {
            return false;
        };
        let tick = world.tick;
        let owner_alive = world.entities.hp(owner_idx) > 0.;
        if !owner_alive
            && let KitEffectKind::Attachment {
                host_id,
                is_devour: true,
                ..
            } = self.kind
        {
            let mut ctx = HeroKitContext::new(world, events, owner_idx);
            ctx.consume_mark(owner_idx, marks::GRUMPJAW_EATING);
            if let Some(hj) = ctx.room.index(host_id) {
                ctx.consume_mark(hj, marks::GRUMPJAW_EATEN);
            }
        }
        let active_mine = world.is_aral_lane()
            && matches!(self.kind, KitEffectKind::TrapZone { .. })
            && world.entities[owner_idx].type_id == EntityTemplate::Ylva.as_raw();
        if !owner_alive
            && !active_mine
            && !matches!(
                self.kind,
                KitEffectKind::DelayedBlast { .. }
                    | KitEffectKind::AlphaExplosion(_)
                    | KitEffectKind::YlvaDetonation { .. }
                    | KitEffectKind::SummonPet(_)
                    | KitEffectKind::CelesteBlast { .. }
                    | KitEffectKind::Projectile {
                        impact: ProjectileImpact::CelesteSolarStar { .. },
                        ..
                    }
                    | KitEffectKind::VaryaStrike { .. }
                    | KitEffectKind::Valkyrie { .. }
                    | KitEffectKind::RupturedGround { .. }
                    | KitEffectKind::SkaarfGoop(_)
                    | KitEffectKind::SkyeVolley { .. }
                    | KitEffectKind::OverTime(_)
            )
        {
            if matches!(
                self.kind,
                KitEffectKind::GroundZone {
                    zone_kind: ZoneKind::RonaRedMist,
                    ..
                }
            ) {
                HeroKitContext::new(world, events, owner_idx).clear_recast(AbilitySlot::C);
            }
            return false;
        }

        match &mut self.kind {
            KitEffectKind::SkyeVolley {
                shape,
                active_tick,
                end_tick,
                interval,
                damage,
                slow,
                stun_ticks,
            } => {
                if tick < *active_tick || !(tick - *active_tick).is_multiple_of(*interval) {
                    return true;
                }
                let center = self.position;
                let mut ctx = HeroKitContext::new(world, events, owner_idx);
                // Both client templates place nine visual missiles on one
                // field. The line's outer attachments are at local z +/-4.
                let reach = |e: &crate::Entity| crate::ecs::world::basic_attack_collision_radius(e);
                let mut hits = match *shape {
                    crate::SkyeVolleyShape::Cluster => {
                        ctx.enemies_in_range_of(center, false, |e| 2. + reach(e))
                    }
                    crate::SkyeVolleyShape::Line { forward: [x, z] } => {
                        let a = Position {
                            x: center.x - 4. * z,
                            y: center.y + 4. * x,
                        };
                        let b = Position {
                            x: center.x + 4. * z,
                            y: center.y - 4. * x,
                        };
                        let mut candidates =
                            ctx.enemies_in_range_of(center, false, |e| 5. + reach(e));
                        candidates.retain(|&i| {
                            point_to_segment_dist(ctx.room.entities.position(i), a, b)
                                <= 1. + reach(&ctx.room.entities[i])
                        });
                        candidates
                    }
                };
                hits.reverse();
                let mult = ctx.talent_dmg_mult(AbilitySlot::C);
                for i in hits {
                    if tick == *active_tick {
                        ctx.apply_stun_ticks(i, *stun_ticks);
                        continue;
                    }
                    let target = ctx.room.entities[i].id;
                    if ctx.try_slow_ticks(i, *slow, *interval) {
                        ctx.events.push(
                            crate::HeroAbilityEvent::SkyeVolleyHit {
                                source: ctx.caster_id(),
                                target,
                            }
                            .into(),
                        );
                    }
                    let scale = if ctx.room.entities[i].kind == Kind::Hero {
                        1.
                    } else {
                        0.7
                    };
                    ctx.deal_damage_with_effect(
                        i,
                        *damage * scale * mult,
                        DamageSchool::Crystal,
                        0.,
                        false,
                        crate::ImpactEffect::SkyeVolley,
                    );
                }
                tick < *end_tick
            }
            KitEffectKind::BaptisteOrdained {
                target_id,
                rank,
                impact_tick,
            } => {
                if tick < *impact_tick {
                    return true;
                }
                crate::heroes::kits::baptiste::place_prison(
                    &mut HeroKitContext::new(world, events, owner_idx),
                    *target_id,
                    *rank,
                );
                false
            }
            KitEffectKind::RoseTrail { end_tick, speed } => {
                if tick >= *end_tick {
                    return false;
                }
                let mut ctx = HeroKitContext::new(world, events, owner_idx);
                let midpoint = Position {
                    x: (self.position.x + self.goal.x) * 0.5,
                    y: (self.position.y + self.goal.y) * 0.5,
                };
                for ally in
                    ctx.allies_in_radius(midpoint, midpoint.dist(self.goal) + 1.2, true, true)
                {
                    if point_to_segment_dist(
                        ctx.room.entities.position(ally),
                        self.position,
                        self.goal,
                    ) <= 1.2
                    {
                        ctx.add_buff_ticks(ally, BuffStatKind::MoveSpeedFlat, *speed, 3);
                        ctx.room.entities.status_mut(ally).clear_slow();
                    }
                }
                true
            }
            KitEffectKind::Homing { .. } => unreachable!("homing projectiles advance separately"),
            KitEffectKind::ScheduledProjectile {
                release_tick,
                shot,
                definition,
            } => {
                if tick < *release_tick {
                    return true;
                }
                if *definition == crate::ProjectileDefinition::CaineTripleTap
                    && !crate::heroes::kits::caine::fire(&mut HeroKitContext::new(
                        world, events, owner_idx,
                    ))
                {
                    return false;
                }
                let moving_dust = (world.is_aral_lane() || world.halcyon_fold_state().is_some())
                    && matches!(
                        definition,
                        crate::ProjectileDefinition::KarasDustBlade
                            | crate::ProjectileDefinition::KarasDustBurst
                    );
                let (origin, goal) = if moving_dust
                    || matches!(
                        definition,
                        crate::ProjectileDefinition::SamuelBolt
                            | crate::ProjectileDefinition::SamuelEmpoweredBolt
                    ) {
                    let start = world.entities.position(owner_idx);
                    let end = clamp_map_pos(Position {
                        x: start.x + self.goal.x - self.position.x,
                        y: start.y + self.goal.y - self.position.y,
                    });
                    (start, end)
                } else {
                    (self.position, self.goal)
                };
                HeroKitContext::new(world, events, owner_idx).spawn_effect_with_projectile(
                    (**shot).clone(),
                    origin,
                    goal,
                    Some(*definition),
                );
                if let KitEffectKind::Projectile {
                    impact: ProjectileImpact::CaineTripleTap { last: true, .. },
                    ..
                } = **shot
                {
                    crate::heroes::kits::caine::finish_triple_tap(&mut HeroKitContext::new(
                        world, events, owner_idx,
                    ));
                }
                false
            }
            KitEffectKind::FixedDash(flight) => flight.advance(
                &mut HeroKitContext::new(world, events, owner_idx),
                self.position,
                self.goal,
            ),
            KitEffectKind::WarhawkAim {
                rank,
                release_tick,
                targets,
            } => {
                if tick < *release_tick {
                    return true;
                }
                crate::heroes::kits::warhawk_fire_barrage(
                    &mut HeroKitContext::new(world, events, owner_idx),
                    *rank,
                    targets,
                );
                false
            }
            KitEffectKind::Valkyrie { rank, impact_tick } => {
                if tick < *impact_tick {
                    return true;
                }
                crate::heroes::kits::valkyrie_impact(
                    &mut HeroKitContext::new(world, events, owner_idx),
                    self.position,
                    *rank,
                );
                false
            }
            KitEffectKind::LanceWallStun {
                victim,
                impact,
                stun_seconds,
            } => {
                if tick < *impact {
                    return true;
                }
                if let Some(index) = world.index(*victim)
                    && world.entities.hp(index) > 0.
                {
                    HeroKitContext::new(world, events, owner_idx)
                        .apply_precise_stun(index, *stun_seconds);
                }
                false
            }
            KitEffectKind::TwistedStroke {
                victim,
                rank,
                impact,
            } => {
                if tick < *impact {
                    return true;
                }
                if let Some(index) = world.index(*victim)
                    && world.entities.hp(index) > 0.
                {
                    crate::heroes::kits::glaive::twisted_stroke(
                        &mut HeroKitContext::new(world, events, owner_idx),
                        *rank,
                        index,
                    );
                }
                false
            }
            KitEffectKind::AlphaExplosion(blast) => blast.advance(
                &mut HeroKitContext::new(world, events, owner_idx),
                self.position,
            ),
            KitEffectKind::Alpha(phase) => phase.advance(
                &mut HeroKitContext::new(world, events, owner_idx),
                self.position,
                self.goal,
            ),
            KitEffectKind::Bloodsong(spell) => {
                spell.advance(&mut HeroKitContext::new(world, events, owner_idx))
            }
            KitEffectKind::Gauntlet(field) => field.advance(
                &mut HeroKitContext::new(world, events, owner_idx),
                self.position,
            ),
            KitEffectKind::SkaarfGoop(pool) => {
                crate::heroes::kits::skaarf::advance(
                    &mut HeroKitContext::new(world, events, owner_idx),
                    self.position,
                    pool,
                );
                if let Some(child) = &mut self.child {
                    child.until = pool.end_tick;
                }
                true
            }
            KitEffectKind::RupturedGround {
                rank,
                rupture,
                end_tick,
            } => {
                if tick >= *end_tick {
                    return false;
                }
                if tick >= *rupture && (tick - *rupture).is_multiple_of(TICK_HZ / 10) {
                    crate::heroes::kits::rupture_ground(
                        &mut HeroKitContext::new(world, events, owner_idx),
                        self.position,
                        *rank,
                        tick == *rupture,
                    );
                }
                true
            }
            KitEffectKind::WarhawkWarning { impact_tick } => tick < *impact_tick,
            KitEffectKind::ViolaDrowsy {
                target,
                sleep_tick,
                sleep_ticks,
                slow,
            } => {
                let Some(victim) = world.index(*target).filter(|&i| world.entities.hp(i) > 0.0)
                else {
                    return false;
                };
                let mut ctx = HeroKitContext::new(world, events, owner_idx);
                if tick >= *sleep_tick {
                    ctx.apply_sleep_ticks(victim, *sleep_ticks, false);
                    return false;
                }
                let ramp = 1.0 - sleep_tick.saturating_sub(tick) as f32 / (3 * TICK_HZ) as f32;
                ctx.apply_slow_ticks(victim, *slow * ramp.clamp(0.0, 1.0), 2);
                true
            }
            KitEffectKind::PetalSeed {
                rank,
                sprout_tick,
                armed_tick,
                end_tick,
            } => {
                tick < *end_tick
                    && crate::heroes::kits::petal_seed_tick(
                        &mut HeroKitContext::new(world, events, owner_idx),
                        self.position,
                        *rank,
                        *sprout_tick,
                        *armed_tick,
                    )
            }
            KitEffectKind::LorelaiWaterwall {
                target,
                rank,
                release_tick,
            } => {
                if tick < *release_tick {
                    return true;
                }
                if let Some(ally) = world.index(*target).filter(|&i| world.entities.hp(i) > 0.0) {
                    let center = world.entities.position(ally);
                    crate::heroes::kits::lorelai_spawn_splash(
                        &mut HeroKitContext::new(world, events, owner_idx),
                        center,
                        *rank,
                        0.0,
                        false,
                    );
                }
                false
            }
            KitEffectKind::LyraPortal {
                radius,
                caster_transit,
                initial_occupants,
                opens_at,
                cooldown_ticks,
                enemy_open_tick,
                end_tick,
                speed,
                speed_duration,
            } => {
                if tick >= *end_tick {
                    return false;
                }
                let initial = *caster_transit == Some(tick);
                if !initial && tick < *opens_at {
                    return true;
                }
                let mut ctx = HeroKitContext::new(world, events, owner_idx);
                for i in 0..ctx.room.entities.len() {
                    if ctx.room.entities[i].kind != Kind::Hero || (initial && i != owner_idx) {
                        continue;
                    }
                    let origin = ctx.room.entities.position(i);
                    let actor = ctx.room.entities[i].id;
                    // Death ends the opening lockout even if the hero respawns
                    // inside this gate. Only the caster's first transit ignores range.
                    if ctx.room.entities.hp(i) <= 0.0
                        || (!initial && origin.dist(self.position) > *radius)
                    {
                        initial_occupants.retain(|id| *id != actor);
                        continue;
                    }
                    if !initial {
                        if tick == *opens_at {
                            initial_occupants.push(actor);
                        }
                        if initial_occupants.contains(&actor)
                            || (ctx.room.entities[i].team != self.team && tick < *enemy_open_tick)
                            || ctx
                                .room
                                .entities
                                .status(i)
                                .bulwark_portal_until
                                .is_some_and(|end| end > tick)
                            || ctx.mark_stacks(i, marks::LYRA_PORTAL_USED) > 0
                        {
                            continue;
                        }
                    }
                    // Only the caster's opening transit overshoots the far gate.
                    // Later 0409s in both directions land at the center.
                    let dest = if initial {
                        let (dx, dy) = dir_between(self.position, self.goal);
                        ctx.room
                            .project_spell_landing(Position {
                                x: self.goal.x + dx,
                                y: self.goal.y + dy,
                            })
                            .unwrap_or(self.goal)
                    } else {
                        self.goal
                    };
                    if ctx.room.bulwark_blocks_leap(i, dest) {
                        continue;
                    }
                    ctx.supersede_flights(i, super::flight::Displacement::Superseded);
                    ctx.room.place_spell_actor(i, dest, ctx.events);
                    ctx.add_mark_ticks(i, marks::LYRA_PORTAL_USED, 1, 1, *cooldown_ticks);
                    ctx.add_decaying_speed_mark(
                        i,
                        marks::LYRA_PORTAL_SPEED,
                        *speed,
                        *speed_duration,
                    );
                    if initial {
                        ctx.add_mark(i, marks::LYRA_PORTAL_EXIT, 1, 1, 0.5);
                    }
                    ctx.emit_forced_move(
                        actor,
                        crate::ForcedMoveKind::Portal,
                        origin,
                        dest,
                        0.0,
                        0.0,
                        0.0,
                    );
                }
                true
            }
            KitEffectKind::VaryaChain {
                target,
                charge_tick,
                contact_tick,
                lethal_center,
            } => {
                if tick < *charge_tick {
                    return true;
                }
                crate::heroes::kits::varya_chain_charge(
                    &mut HeroKitContext::new(world, events, owner_idx),
                    self.position,
                    *target,
                    *charge_tick,
                    *contact_tick,
                    *lethal_center,
                )
            }
            KitEffectKind::VaryaStrike {
                target,
                warning_tick,
                impact_tick,
                template,
                radius,
                damage,
                repeat_mult,
                minion_mult,
            } => {
                if tick < *warning_tick {
                    return true;
                }
                if self.child.is_none() {
                    let Some(victim) = world.index(*target).filter(|&i| world.entities.hp(i) > 0.)
                    else {
                        return false;
                    };
                    let center = world.entities.position(victim);
                    self.position = center;
                    // Snapshot the target when the warning becomes visible.
                    // The target can subsequently walk out of the circle.
                    let facing = world
                        .entities
                        .status(victim)
                        .motion_heading
                        .unwrap_or_default();
                    self.child = Some(super::ChildVisual {
                        actor: None,
                        cast_origin: world.entities.position(owner_idx),
                        motion_heading: Some(facing),
                        template: *template,
                        visible_from: tick,
                        // Death follows the hit, e.g. #35208 -> #35285.
                        until: *impact_tick + 3 * TICK_HZ / 10,
                    });
                }
                if tick == *impact_tick {
                    let mut ctx = HeroKitContext::new(world, events, owner_idx);
                    let source = ctx.caster_id();
                    let base = *damage * ctx.talent_dmg_mult(AbilitySlot::C);
                    for j in ctx.enemies_in_radius(self.position, *radius, false) {
                        let mut raw = base;
                        if ctx.room.entities[j].kind != Kind::Hero {
                            raw *= *minion_mult;
                        }
                        // #35212, #35475 and #35787 each deal 121.4039
                        // and carry distinct hit markers 987, 988, 989.
                        // Only coincident circles in one wave share a mark.
                        let overlap = ctx
                            .kit_of(j)
                            .and_then(|kit| kit.marks.get(&marks::VARYA_STRIKE_HIT))
                            .is_some_and(|mark| mark.source_id == source && mark.until > tick);
                        if overlap {
                            raw *= *repeat_mult;
                        } else {
                            ctx.add_mark_ticks(j, marks::VARYA_STRIKE_HIT, 1, 1, 1);
                            ctx.events.push(
                                crate::HeroAbilityEvent::VaryaStrikeHit {
                                    source,
                                    target: ctx.room.entities[j].id,
                                    template: *template,
                                }
                                .into(),
                            );
                        }
                        ctx.deal_damage_with_effect(
                            j,
                            raw,
                            DamageSchool::Crystal,
                            0.,
                            false,
                            crate::ImpactEffect::VaryaStrike,
                        );
                    }
                }
                self.child.is_some_and(|visual| tick < visual.until)
            }
            KitEffectKind::MagnusOblivion { release_tick, rank } => {
                if tick < *release_tick {
                    return true;
                }
                crate::heroes::kits::magnus_oblivion(
                    &mut HeroKitContext::new(world, events, owner_idx),
                    self.position,
                    self.goal,
                    *rank,
                );
                false
            }
            KitEffectKind::VoxPulse {
                rank,
                started,
                until,
                contacts,
            } => vox::tick_pulse(
                &mut HeroKitContext::new(world, events, owner_idx),
                self.position,
                *rank,
                *started,
                *until,
                contacts,
            ),
            KitEffectKind::VoxZoomFollowup { target, rank, due } => {
                if tick < *due {
                    return true;
                }
                if let Some(victim) = world.index(*target)
                    && world.entities.hp(victim) > 0.
                    && !world.is_untargetable(victim)
                {
                    vox::zoom(
                        &mut HeroKitContext::new(world, events, owner_idx),
                        victim,
                        *rank,
                        false,
                    );
                }
                false
            }
            KitEffectKind::VoxSonicZoomVolley { release_tick, rank } => {
                if tick < *release_tick {
                    return true;
                }
                crate::heroes::kits::vox_sonic_zoom_volley(
                    &mut HeroKitContext::new(world, events, owner_idx),
                    *rank,
                );
                false
            }
            KitEffectKind::CelesteBlast {
                release_tick,
                radius,
                damage,
                blast,
            } => {
                // The server counts placement in the delay. #4162, #5870
                // and #3819 land at +0.5, +0.3 and +0.7 seconds respectively.
                // The core stays on the field through its full 0.8 s timer.
                let impact = release_tick.saturating_sub(TICK_HZ / 10);
                if tick < impact {
                    return true;
                }
                if tick == impact {
                    blast.resolve(
                        &mut HeroKitContext::new(world, events, owner_idx),
                        self.position,
                        *radius,
                        *damage,
                    );
                }
                self.child.is_some_and(|visual| tick < visual.until)
            }
            KitEffectKind::DelayedBlast {
                ability_slot,
                release_tick,
                radius,
                inner_radius,
                damage,
                outer_mult,
                school,
                stun_ticks,
                root_ticks,
                sleep_ticks,
                sleep_unwaking,
                slow_pct,
                slow_ticks,
                reveal_ticks,
                bonus_mark,
                minion_mult,
                applies_mark,
            } => {
                if tick < *release_tick {
                    return true;
                }
                let center = self.position;
                let mut ctx = HeroKitContext::new(world, events, owner_idx);
                let hits = ctx.enemies_in_radius(center, *radius, false);
                for j in hits {
                    let dist = ctx.room.entities.position(j).dist(center);
                    let mut raw = *damage;
                    if *inner_radius > 0.0 && dist > *inner_radius {
                        raw *= *outer_mult;
                    }
                    if let Some((mark_id, mult)) = bonus_mark
                        && ctx.mark_stacks(j, *mark_id) > 0
                    {
                        raw *= 1.0 + *mult;
                    }
                    if !matches!(ctx.room.entities[j].kind, Kind::Hero) {
                        raw *= *minion_mult;
                    }
                    let slot = slot_from_idx(*ability_slot);
                    let missile = ctx.caster_type() == EntityTemplate::Skye.as_raw()
                        && slot == AbilitySlot::B;
                    if missile {
                        if ctx.mark_stacks(j, marks::SKYE_MISSILE_HIT) > 0 {
                            let rank = ctx.room.entities.ability_ranks(ctx.caster)[1].max(1);
                            raw *= ctx
                                .vars("Ability__Skye__B", rank)
                                .var("MULTI_HIT_DECAY", [0.2; 5]);
                        }
                        // #19249..19437: all four blasts refresh a one
                        // second marker, including the 200 ms gaps.
                        ctx.add_mark(j, marks::SKYE_MISSILE_HIT, 1, 1, 1.);
                        ctx.events.push(
                            crate::HeroAbilityEvent::SkyeMissileHit {
                                source: ctx.caster_id(),
                                target: ctx.room.entities[j].id,
                            }
                            .into(),
                        );
                    }
                    let mult = ctx.talent_dmg_mult(slot);
                    let effect = if ctx.caster_type() == EntityTemplate::Baron.as_raw()
                        && slot == AbilitySlot::A
                    {
                        crate::ImpactEffect::BaronMortar
                    } else if missile {
                        crate::ImpactEffect::SkyeMissile
                    } else {
                        crate::ImpactEffect::Standard
                    };
                    ctx.deal_damage_with_effect(j, raw * mult, *school, 0.0, false, effect);
                    if *stun_ticks > 0 {
                        ctx.apply_stun_ticks(j, *stun_ticks);
                    }
                    if *root_ticks > 0 {
                        ctx.apply_root_ticks(j, *root_ticks);
                    }
                    if *sleep_ticks > 0 {
                        ctx.apply_sleep_ticks(j, *sleep_ticks, *sleep_unwaking);
                    }
                    if *slow_ticks > 0 && *slow_pct > 0.0 {
                        if matches!(effect, crate::ImpactEffect::BaronMortar) {
                            super::slows::AbilitySlow::Mortar.apply_ticks(
                                &mut ctx,
                                j,
                                *slow_pct,
                                *slow_ticks,
                            );
                        } else {
                            ctx.apply_slow_ticks(j, *slow_pct, *slow_ticks);
                        }
                    }
                    if *reveal_ticks > 0 {
                        let until = tick + *reveal_ticks;
                        ctx.room.apply_true_sight_reveal(j, until);
                    }
                    if let Some((m, add, dur_ticks)) = applies_mark {
                        ctx.add_mark_ticks(j, *m, *add, 10, *dur_ticks);
                    }
                }
                false
            }
            KitEffectKind::Projectile {
                ability_slot,
                rank,
                speed_per_tick,
                radius,
                damage,
                school,
                piercing,
                returning,
                return_to_caster,
                repeat_mult,
                splash_damage,
                splash_radius,
                stun_ticks,
                root_ticks,
                silence_ticks,
                slow_pct,
                slow_ticks,
                minion_mult,
                resets_cd_on_hit,
                applies_mark,
                destroys_projectiles,
                impact,
                hit_actors,
            } => {
                if *returning {
                    self.goal = world.entities.position(owner_idx);
                }
                let prev = self.position;
                if let ProjectileImpact::PrimeDirective { launch_tick } = *impact {
                    // ARAL 00 #55777, #27962 and #66180 stop around 1, 4
                    // and 7 m. The first sweep starts at the muzzle.
                    const STEP: u64 = TICK_HZ / 10;
                    let age = tick.saturating_sub(launch_tick);
                    // Newly spawned effects first run on the next tick.
                    let distance = if age == 1 {
                        *radius
                    } else if age.is_multiple_of(STEP) {
                        *speed_per_tick * STEP as f32
                    } else {
                        return true;
                    };
                    self.position = prev.advance(self.goal, distance);
                    if let Some(target) = crate::heroes::kits::alpha::scan(
                        &mut HeroKitContext::new(world, events, owner_idx),
                        *rank,
                        prev,
                        self.position,
                        *radius,
                    ) {
                        hit_actors.push(target);
                        return false;
                    }
                    return !impact.arrived(self.position, self.goal);
                }
                // ARAL 06 bottles and 07 fireballs travel in 100 ms
                // steps. Preserve the segment for collision tests.
                let stride = if let ProjectileImpact::BaptisteBadMojo { launch_tick }
                | ProjectileImpact::AcesHigh { launch_tick, .. }
                | ProjectileImpact::MagnusAral { launch_tick }
                | ProjectileImpact::KarasWind { launch_tick }
                | ProjectileImpact::CelesteSolarStar { launch_tick, .. }
                | ProjectileImpact::SkaarfSpitfire { launch_tick, .. } = *impact
                {
                    const STEP: u64 = TICK_HZ / 10;
                    let age = tick.saturating_sub(launch_tick);
                    if age == 0 || !age.is_multiple_of(STEP) {
                        return true;
                    }
                    STEP as f32
                } else {
                    1.
                };
                let wind = matches!(impact, ProjectileImpact::KarasWind { .. });
                let dust = wind && !*piercing;
                // ARAL 04: all 29 Dust stops lie 3.9–4.0, 7.0–7.3 or
                // 10 units out. The muzzle is ahead of the 040F origin.
                let muzzle = if dust
                    && matches!(*impact, ProjectileImpact::KarasWind { launch_tick } if tick == launch_tick + TICK_HZ / 10)
                {
                    *radius
                } else {
                    0.
                };
                let next = prev.advance(self.goal, *speed_per_tick * stride + muzzle);
                self.position = next;
                if let ProjectileImpact::KrulHellrazor { traveled, .. } = impact {
                    *traveled += prev.dist(next);
                }
                if let ProjectileImpact::IshtarBlade { actor } = *impact
                    && !super::summon::move_blade(world, self.owner_id, actor, next)
                {
                    return false;
                }

                if *destroys_projectiles {
                    world.destroy_projectiles_on_segment(self.team, prev, next, *radius, events);
                }
                let owner_tid = world.entities[owner_idx].type_id;
                let kestrel_ult = owner_tid == EntityTemplate::Kestrel.as_raw()
                    && *ability_slot == AbilitySlot::C.idx() as u8;
                let heroes_only_shot = matches!(
                    impact,
                    ProjectileImpact::KrulHellrazor { .. }
                        | ProjectileImpact::ChurnwalkerChain { .. }
                );
                // Stormforged Spear passes through lane minions. In the
                // two ARAL captures 966 lands on 33 heroes, 15 towers and
                // three crystals. Keep pets and jungle creatures eligible.
                let spear = matches!(impact, ProjectileImpact::VaryaSpear { .. });
                // ARAL 06: Bad Mojo terminates on the first victim. #5482
                // hits a lane minion and #6634 hits a turret.
                let mojo = matches!(impact, ProjectileImpact::BaptisteBadMojo { .. });
                let spitfire = matches!(impact, ProjectileImpact::SkaarfSpitfire { .. });
                let solar = matches!(impact, ProjectileImpact::CelesteSolarStar { .. });
                let arcane = matches!(impact, ProjectileImpact::MagnusAral { .. });
                let card = matches!(impact, ProjectileImpact::AcesHigh { .. });
                // 8033dd36: all 35 Triple Tap contacts with turret 2015 deal
                // 162.5 weapon damage before armor (#11185: 162.5 / 1.32).
                let triple_tap = matches!(impact, ProjectileImpact::CaineTripleTap { .. });
                let swept = mojo
                    || spitfire
                    || solar
                    || arcane
                    || wind
                    || card
                    || triple_tap
                    || kestrel_ult;
                let wait_for_it = world.is_aral_lane()
                    && owner_tid == EntityTemplate::Vox.as_raw()
                    && *ability_slot == AbilitySlot::C.idx() as u8;
                let swept_contact = |i: usize| {
                    let actor = &world.entities[i];
                    // Triple Tap keeps its unit padding, but structures block
                    // the bullet at the near edge of their full hitbox.
                    let padding = if triple_tap
                        && matches!(actor.kind, Kind::Hero | Kind::Minion | Kind::Neutral)
                    {
                        PROJECTILE_HIT_PADDING
                    } else {
                        crate::ecs::world::basic_attack_collision_radius(actor)
                    };
                    first_contact(prev, next, world.entities.position(i), *radius + padding)
                };
                let shade = if let ProjectileImpact::BaptisteShade {
                    direction,
                    army,
                    fear,
                } = *impact
                {
                    Some((direction, army, fear))
                } else {
                    None
                };
                let shade_contacts = |room: &Room<'_>, i, direction, army| {
                    crate::heroes::kits::baptiste::shade_contacts(
                        &room.entities[i],
                        room.entities.position(i),
                        prev,
                        next,
                        direction,
                        army,
                    )
                };
                let mut hit_targets = Vec::new();
                for j in 0..world.entities.len() {
                    let e = &world.entities[j];
                    if e.team == self.team
                        || world.entities.hp(j) <= 0.0
                        || world.is_untargetable(j)
                        || (heroes_only_shot && e.kind != Kind::Hero)
                        || (spear && e.kind == Kind::Minion && e.owner.is_none())
                        || ((card || triple_tap || kestrel_ult) && world.structure_protected(e))
                        || !(matches!(e.kind, Kind::Hero | Kind::Minion | Kind::Neutral)
                            || ((spear
                                || kestrel_ult
                                || card
                                || triple_tap
                                || mojo
                                || spitfire
                                || shade.is_some()
                                || wait_for_it
                                || (wind && *piercing)
                                || arcane)
                                && matches!(e.kind, Kind::Tower | Kind::Crystal | Kind::Armory)))
                    {
                        continue;
                    }
                    if matches!(impact, ProjectileImpact::ChurnwalkerChain { .. })
                        && world.active_mark_stacks(
                            j,
                            marks::CHURNWALKER_TETHER,
                            Some(self.owner_id),
                        ) > 0
                    {
                        continue;
                    }
                    if hit_actors.contains(&e.id) {
                        continue;
                    }
                    let contact = if let Some((direction, army, _)) = shade {
                        shade_contacts(world, j, direction, army) != 0
                    } else if swept || wait_for_it {
                        swept_contact(j).is_finite()
                    } else {
                        point_to_segment_dist(world.entities.position(j), prev, next)
                            <= *radius + PROJECTILE_HIT_PADDING
                    };
                    if contact {
                        hit_targets.push(j);
                    }
                }

                // Skye's tips warn that minions and monsters screen the
                // target. Only Piercing Barrage passes through the line.
                let regular_barrage = owner_tid == EntityTemplate::Skye.as_raw()
                    && *ability_slot == AbilitySlot::A.idx() as u8
                    && !*piercing;
                let stops_at_first = spear
                    || mojo
                    || dust
                    || ((solar || arcane) && !*piercing)
                    || matches!(
                        impact,
                        ProjectileImpact::AnkaDagger
                            | ProjectileImpact::MaleneRibbon
                            | ProjectileImpact::ViolaDiscord
                            | ProjectileImpact::MagnusMissile
                            | ProjectileImpact::SamuelBolt { .. }
                            | ProjectileImpact::KineticPlasma { .. }
                            | ProjectileImpact::KrulHellrazor { .. }
                            | ProjectileImpact::ChurnwalkerChain { .. }
                            | ProjectileImpact::YatesHook { .. }
                    )
                    || triple_tap;
                let stops_at_neutral =
                    owner_tid == EntityTemplate::Reza.as_raw() && *ability_slot == 0;
                if regular_barrage || swept {
                    let contact = |i| {
                        if swept {
                            swept_contact(i)
                        } else {
                            skye_barrage_contact(prev, next, world.entities.position(i))
                        }
                    };
                    hit_targets.sort_by(|&a, &b| {
                        contact(a)
                            .total_cmp(&contact(b))
                            .then_with(|| world.entities[a].id.cmp(&world.entities[b].id))
                    });
                } else if stops_at_first || stops_at_neutral {
                    hit_targets.sort_by(|&a, &b| {
                        world
                            .entities
                            .position(a)
                            .dist(prev)
                            .total_cmp(&world.entities.position(b).dist(prev))
                    });
                }
                if spitfire {
                    let flame_end = hit_targets
                        .iter()
                        .copied()
                        .find(|&target| {
                            matches!(
                                world.entities[target].kind,
                                Kind::Hero | Kind::Tower | Kind::Armory | Kind::Crystal
                            )
                        })
                        .map_or(next, |target| world.entities.position(target));
                    crate::heroes::kits::skaarf::ignite(
                        &mut HeroKitContext::new(world, events, owner_idx),
                        prev,
                        flame_end,
                        *radius,
                    );
                }
                let mut stop_now = false;
                if !hit_targets.is_empty() {
                    let slot = slot_from_idx(*ability_slot);
                    let mut ctx = HeroKitContext::new(world, events, owner_idx);
                    let dmg_mult = ctx.talent_dmg_mult(slot);
                    if owner_tid == 253
                        && slot == AbilitySlot::B
                        && ctx.talent_special() == TalentSpecial::JouleThunderSpeed
                    {
                        let ms = ctx.talent_mod("BONUS_MOVESPEED_STRENGTH").unwrap_or(1.5);
                        let dur = ctx.talent_mod("BONUS_MOVESPEED_DURATION").unwrap_or(2.0);
                        ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, ms, dur);
                    }
                    for j in hit_targets {
                        if ctx.room.entities.hp(j) <= 0.0 {
                            continue;
                        }
                        let target_id = ctx.room.entities[j].id;
                        hit_actors.push(target_id);
                        let kind = ctx.room.entities[j].kind;
                        let is_hero = kind == Kind::Hero;
                        if let ProjectileImpact::AcesHigh {
                            crystal,
                            stun_seconds,
                            ..
                        } = *impact
                        {
                            crate::heroes::kits::gwen::card_hit(
                                &mut ctx,
                                j,
                                *damage,
                                crystal,
                                stun_seconds,
                            );
                            if is_hero {
                                stop_now = true;
                                break;
                            }
                            continue;
                        }
                        let mut raw = *damage * dmg_mult;
                        let barrage =
                            owner_tid == EntityTemplate::Skye.as_raw() && slot == AbilitySlot::A;
                        // #35599 and #35624 straddle a rank-up with the last
                        // rounds already in flight. Resolve damage at contact.
                        let current_rank = if barrage {
                            let r = ctx.room.entities.ability_ranks(ctx.caster)[slot.idx()].max(1);
                            raw = crate::heroes::kits::skye_barrage_damage(&ctx, r) * dmg_mult;
                            r
                        } else {
                            *rank
                        };
                        let locked = barrage
                            && ctx.kit().is_some_and(|kit| {
                                kit.lock_target_id == target_id && tick < kit.lock_target_until
                            });
                        if locked {
                            // Forward Barrage #28323 (45 CP) and #39630 (130 CP):
                            // 34.1 * 1.19 and 57.4 * 1.36 before shield reduction.
                            raw *= 1.
                                + ctx.vars("Ability__Skye__A", current_rank).var_scaled(
                                    "LockOnBonus",
                                    [0.1; 5],
                                    0.002,
                                    0.,
                                    0.,
                                    0.,
                                );
                        }
                        let mut shade_count = 0;
                        if let Some((direction, army, seconds)) = shade {
                            shade_count = shade_contacts(ctx.room, j, direction, army);
                            crate::heroes::kits::baptiste::shade_hit(
                                &mut ctx, target_id, direction, seconds, true,
                            );
                            // ARAL 06 #19811..19816: two simultaneous contacts,
                            // one 48-crystal impact at rank 1 (120 DPS).
                            if matches!(kind, Kind::Tower | Kind::Crystal | Kind::Armory) {
                                raw *= 0.4;
                            }
                        } else if spitfire {
                            if matches!(kind, Kind::Minion | Kind::Neutral) {
                                raw *= *minion_mult;
                            }
                            if kind == Kind::Tower
                                && ctx.room.entities.position(j).dist(ctx.caster_pos())
                                    > ctx.room.entity_attack_range(j)
                            {
                                let v = ctx.vars("Ability__Skaarf__A", *rank);
                                raw *= 1. - v.var("OutOfTurretRangeDamageReduction", [0.33; 5]);
                            }
                        } else if mojo || wait_for_it || arcane || wind || triple_tap {
                            // Bad Mojo hits towers and crystals for its full base
                            // value. Both waves of Wait for It also deal full
                            // damage to structures (ARAL 06 #17834 and #17948), as
                            // does Triple Tap.
                            if matches!(kind, Kind::Minion | Kind::Neutral) {
                                raw *= *minion_mult;
                            }
                        } else if kestrel_ult
                            && matches!(kind, Kind::Tower | Kind::Crystal | Kind::Armory)
                        {
                            // One Shot One Kill lists a reduction. Piercing Shot
                            // supplies a separate direct multiplier for turrets.
                            let reduction = ctx.var(
                                "Ability__Kestrel__C",
                                *rank,
                                "STRUCTURE_DAMAGE_REDUCTION",
                                [0.5; 5],
                            );
                            raw *= if kind == Kind::Tower
                                && ctx.talent_special() == TalentSpecial::KestrelUltPierces
                            {
                                ctx.talent_mod("TURRET_DAMAGE").unwrap_or(1. - reduction)
                            } else {
                                1. - reduction
                            };
                        } else if kind == Kind::Tower {
                            raw *= ctx.talent_mod("TURRET_DAMAGE").unwrap_or(0.2);
                        } else if !is_hero {
                            raw *= *minion_mult;
                        }
                        if spitfire {
                            // 2becf48d #23876, #23910, #23923: 90.12,
                            // 76.61, 65.12. Decay the projectile itself
                            // after every hit, before the next victim's
                            // minion modifier and mitigation are computed.
                            *damage *= *repeat_mult;
                        } else if hit_actors.len() > 1 {
                            raw *= *repeat_mult;
                        }
                        if matches!(impact, ProjectileImpact::IshtarBlade { .. }) {
                            let repeats = ctx.mark_stacks(j, marks::ISHTAR_BLADE_DASH_HIT);
                            let reduction = ctx.var(
                                "Ability__Ishtar__A",
                                *rank,
                                "MULTIHIT_DAMAGE_REDUCTION",
                                [0.25; 5],
                            );
                            raw *= (1.0 - reduction).powi(i32::from(repeats));
                            ctx.add_mark(j, marks::ISHTAR_BLADE_DASH_HIT, 1, 4, 1.0);
                        }
                        if let ProjectileImpact::AnkaKnife { extra_hit } = *impact {
                            if ctx.mark_stacks(j, marks::ANKA_KNIFE_HIT) > 0 {
                                raw *= extra_hit;
                            }
                            ctx.add_mark(j, marks::ANKA_KNIFE_HIT, 1, 1, 0.5);
                        }
                        if owner_tid == 273 && slot == AbilitySlot::B && is_hero {
                            ctx.add_resource(10.0);
                        }
                        let caine_bullet = owner_tid == EntityTemplate::Caine.as_raw()
                            && matches!(slot, AbilitySlot::A | AbilitySlot::C);
                        if owner_tid == EntityTemplate::Joule.as_raw() && slot == AbilitySlot::B {
                            let bonus = ctx.room.kit_bonus_stats(owner_idx);
                            let mut items = ctx.room.entities[owner_idx].item_stats;
                            items.crit_chance = (items.crit_chance + bonus.crit_chance).min(1.0);
                            items.crit_damage += bonus.crit_damage;
                            raw *= crate::items::shop::weapon_multiplier(
                                &mut ctx.room.state.crit_rng,
                                items,
                            );
                        }
                        let arcane_mark = match impact {
                            ProjectileImpact::MagnusMissile => {
                                ctx.consume_mark(j, marks::ARCANE_MARK) > 0
                            }
                            ProjectileImpact::MagnusBinding
                            | ProjectileImpact::MagnusAral { .. } => {
                                ctx.mark_stacks(j, marks::ARCANE_MARK) > 0
                            }
                            _ => false,
                        };
                        if barrage {
                            let moving = locked
                                && ctx.room.entities.walked_position(owner_idx, tick).is_some();
                            let next = &mut ctx.room.state.next_id;
                            let mut reserve = |count| {
                                let instance = *next;
                                *next += count;
                                instance
                            };
                            let effect = crate::ImpactEffect::SkyeBarrage {
                                lock_refresh: locked.then(|| reserve(2)),
                                piercing: (*piercing).then(|| reserve(1)),
                                hit: reserve(1),
                                jump_jets: moving.then(|| reserve(1)),
                            };
                            ctx.deal_damage_with_effect(j, raw, *school, 0., false, effect);
                        } else if caine_bullet {
                            ctx.deal_damage_with_effect(
                                j,
                                raw,
                                *school,
                                0.0,
                                true,
                                crate::ImpactEffect::CaineBullet,
                            );
                        } else if solar {
                            crate::heroes::native::celeste::solar_hit(&mut ctx, j, raw);
                        } else if wait_for_it {
                            vox::wave_contact(&mut ctx, j, raw, *silence_ticks > 0);
                        } else if wind {
                            crate::heroes::native::karas::contact(
                                &mut ctx,
                                j,
                                raw,
                                *slow_pct,
                                *slow_ticks,
                            );
                        } else if arcane {
                            let trigger = if *piercing {
                                crate::MagnusTrigger::Binding
                            } else {
                                crate::MagnusTrigger::MysticMissile
                            };
                            let stun = if is_hero && arcane_mark {
                                *stun_ticks
                            } else {
                                0
                            };
                            magnus::contact(&mut ctx, j, trigger, raw, stun);
                        } else if let ProjectileImpact::VaryaSpear {
                            chain_damage,
                            stun_seconds,
                            ..
                        } = *impact
                        {
                            crate::heroes::native::varya::spear(
                                &mut ctx,
                                pending,
                                j,
                                raw,
                                chain_damage * dmg_mult,
                                stun_seconds,
                            );
                        } else if mojo {
                            crate::heroes::kits::baptiste::bad_mojo(
                                &mut ctx,
                                j,
                                raw,
                                *slow_pct,
                                *slow_ticks,
                            );
                        } else if shade.is_some() {
                            ctx.deal_damage_with_effect(
                                j,
                                raw,
                                *school,
                                0.,
                                false,
                                crate::ImpactEffect::BaptisteShade,
                            );
                            if let Some((direction, _, seconds)) = shade {
                                for _ in 1..shade_count {
                                    crate::heroes::kits::baptiste::shade_hit(
                                        &mut ctx, target_id, direction, seconds, false,
                                    );
                                }
                            }
                        } else {
                            ctx.deal_damage(j, raw, *school, 0.0, false);
                        }
                        if *stun_ticks > 0
                            && !arcane
                            && is_hero
                            && (!matches!(impact, ProjectileImpact::MagnusBinding) || arcane_mark)
                        {
                            ctx.apply_stun_ticks(j, *stun_ticks);
                        }
                        if *root_ticks > 0 && kind != Kind::Tower {
                            ctx.apply_root_ticks(j, *root_ticks);
                        }
                        if *silence_ticks > 0 && kind != Kind::Tower {
                            ctx.apply_silence_ticks(j, *silence_ticks);
                        }
                        if caine_bullet {
                            crate::heroes::kits::caine::projectile_hit(
                                &mut ctx,
                                j,
                                slot,
                                *slow_pct,
                                *slow_ticks,
                            );
                        } else if !mojo
                            && !wind
                            && *slow_ticks > 0
                            && *slow_pct > 0.0
                            && kind != Kind::Tower
                        {
                            use super::slows::AbilitySlow;
                            if barrage {
                                AbilitySlow::Barrage.apply_ticks(
                                    &mut ctx,
                                    j,
                                    *slow_pct,
                                    *slow_ticks,
                                );
                            } else if matches!(impact, ProjectileImpact::KineticPlasma { .. }) {
                                AbilitySlow::ChargedPlasma.apply_ticks(
                                    &mut ctx,
                                    j,
                                    *slow_pct,
                                    *slow_ticks,
                                );
                            } else {
                                ctx.apply_slow_ticks(j, *slow_pct, *slow_ticks);
                            }
                        }
                        if kind != Kind::Tower
                            && let Some((m, add, dur_ticks)) = applies_mark
                        {
                            if *m == marks::KEEN_EYE {
                                crate::heroes::kits::miho_apply_keen_eye(&mut ctx, j, *add);
                            } else {
                                let max = if matches!(*m, marks::RESONANCE | marks::FIRESTARTER) {
                                    1
                                } else {
                                    10
                                };
                                ctx.add_mark_ticks(j, *m, *add, max, *dur_ticks);
                            }
                        }
                        match *impact {
                            ProjectileImpact::MaleneTendril { fear } if fear > 0.0 && is_hero => {
                                ctx.apply_fear(j, fear);
                            }
                            ProjectileImpact::SkaarfSpitfire { .. } => {
                                crate::heroes::kits::skaarf::burn(&mut ctx, j);
                            }
                            ProjectileImpact::SamuelBolt { heal } if is_hero => {
                                ctx.heal_unit(ctx.caster, heal);
                            }
                            ProjectileImpact::MagnusMissile => {
                                if arcane_mark || ctx.room.entities.hp(j) <= 0.0 {
                                    crate::heroes::kits::magnus_split(&mut ctx, j, slot, *rank);
                                } else {
                                    crate::heroes::kits::magnus_apply_mark(&mut ctx, j);
                                }
                            }
                            ProjectileImpact::MagnusBinding => {
                                crate::heroes::kits::magnus_apply_mark(&mut ctx, j);
                            }
                            ProjectileImpact::AnkaDagger => {
                                crate::heroes::kits::anka_dagger_impact(&mut ctx, j, *rank);
                            }
                            ProjectileImpact::KineticPlasma { grant_stack } if is_hero => {
                                crate::heroes::kits::kinetic_plasma_impact(&mut ctx, grant_stack);
                            }
                            ProjectileImpact::SilvernailBolt {
                                wall_damage,
                                stun,
                                distance,
                            } => {
                                crate::heroes::kits::silvernail_bolt_impact(
                                    &mut ctx,
                                    j,
                                    prev,
                                    next,
                                    wall_damage,
                                    stun,
                                    distance,
                                );
                            }
                            ProjectileImpact::KrulHellrazor {
                                base_damage,
                                base_stun,
                                slow_magnitude,
                                slow_duration,
                                apply_stacks,
                                traveled,
                            } => {
                                let factor = (traveled / 8.0).clamp(0.5, 1.5);
                                ctx.deal_damage(
                                    j,
                                    base_damage * factor,
                                    DamageSchool::Crystal,
                                    0.0,
                                    false,
                                );
                                ctx.apply_stun(j, base_stun * factor);
                                ctx.apply_slow(j, slow_magnitude, slow_duration);
                                crate::heroes::kits::apply_weakness(&mut ctx, j, apply_stacks);
                            }
                            ProjectileImpact::BaptisteShade {
                                fear, direction, ..
                            } if is_hero => {
                                ctx.apply_fear(j, fear);
                                if ctx.room.entities.hero_kit(j).is_some_and(|kit| {
                                    kit.fear_source == ctx.caster_id() && kit.fear_until > ctx.tick
                                }) {
                                    let pos = ctx.room.entities.position(j);
                                    ctx.knockback(
                                        j,
                                        Position {
                                            x: pos.x - direction[0],
                                            y: pos.y - direction[1],
                                        },
                                        2.5,
                                        0.0,
                                    );
                                }
                            }
                            ProjectileImpact::ChurnwalkerChain {
                                dps_pct,
                                tether_range,
                            } => {
                                crate::heroes::kits::churnwalker_hook_impact(
                                    &mut ctx,
                                    j,
                                    dps_pct,
                                    tether_range,
                                );
                            }
                            ProjectileImpact::YatesHook { stun, pull_speed } => {
                                crate::heroes::kits::yates_hook_impact(
                                    &mut ctx, j, stun, pull_speed,
                                );
                            }
                            _ => {}
                        }
                        if owner_tid == EntityTemplate::Vox.as_raw()
                            && slot == AbilitySlot::C
                            && !wait_for_it
                            && *silence_ticks > 0
                            && is_hero
                        {
                            crate::heroes::kits::vox_resonance_bounce(&mut ctx, j);
                        }
                        if *resets_cd_on_hit && is_hero {
                            ctx.reset_slot_cd(slot);
                        }
                        if solar && *splash_damage > 0. {
                            for victim in ctx.enemies_in_radius(next, *splash_radius, false) {
                                if victim != j && !ctx.room.is_untargetable(victim) {
                                    let mult = if ctx.room.entities[victim].kind == Kind::Hero {
                                        1.
                                    } else {
                                        *minion_mult
                                    };
                                    crate::heroes::native::celeste::solar_hit(
                                        &mut ctx,
                                        victim,
                                        *splash_damage * dmg_mult * mult,
                                    );
                                }
                            }
                        } else if mojo && *splash_damage > 0. {
                            crate::heroes::kits::baptiste::mojo_splash(
                                &mut ctx,
                                next,
                                Some(j),
                                *splash_radius,
                                *splash_damage * dmg_mult,
                                *minion_mult,
                            );
                        } else if dust && *splash_damage > 0. {
                            for victim in ctx.enemies_in_radius(next, *splash_radius, false) {
                                if victim != j {
                                    crate::heroes::native::karas::contact(
                                        &mut ctx,
                                        victim,
                                        *splash_damage * dmg_mult,
                                        0.,
                                        0,
                                    );
                                }
                            }
                        } else if *splash_damage > 0.0 {
                            let splash_pos = ctx.room.entities.position(j);
                            let splash_hits =
                                ctx.enemies_in_radius(splash_pos, *splash_radius, false);
                            for sj in splash_hits {
                                if sj != j {
                                    if let ProjectileImpact::SamuelBolt { heal } = *impact
                                        && ctx.room.entities[sj].kind == Kind::Hero
                                    {
                                        ctx.heal_unit(ctx.caster, heal);
                                    }
                                    ctx.deal_damage(
                                        sj,
                                        *splash_damage * dmg_mult,
                                        *school,
                                        0.0,
                                        false,
                                    );
                                }
                            }
                        }
                        if regular_barrage
                            || stops_at_first
                            || ((spitfire || (kestrel_ult && !*piercing))
                                && matches!(
                                    kind,
                                    Kind::Hero | Kind::Tower | Kind::Armory | Kind::Crystal
                                ))
                            || (!*piercing
                                && (is_hero || stops_at_neutral && kind == Kind::Neutral))
                        {
                            stop_now = true;
                            break;
                        }
                    }
                }
                if stop_now || impact.arrived(next, self.goal) {
                    if let ProjectileImpact::SkaarfSpitfire {
                        origin,
                        flaming_sludge: true,
                        ..
                    } = *impact
                    {
                        let rank =
                            world.entities.ability_ranks(owner_idx)[AbilitySlot::B.idx()].max(1);
                        crate::heroes::kits::skaarf::place(
                            &mut HeroKitContext::new(world, events, owner_idx),
                            origin,
                            next,
                            rank,
                            true,
                        );
                    }
                    if mojo && !stop_now && *splash_damage > 0. {
                        let mut ctx = HeroKitContext::new(world, events, owner_idx);
                        let damage = *splash_damage * ctx.talent_dmg_mult(AbilitySlot::A);
                        crate::heroes::kits::baptiste::mojo_splash(
                            &mut ctx,
                            self.goal,
                            None,
                            *splash_radius,
                            damage,
                            *minion_mult,
                        );
                    }
                    if let ProjectileImpact::CaineExecution {
                        blast, threshold, ..
                    } = *impact
                    {
                        let mut ctx = HeroKitContext::new(world, events, owner_idx);
                        crate::heroes::kits::caine_execution_impact(
                            &mut ctx, next, blast, threshold,
                        );
                    }
                    let krul_hit =
                        stop_now && matches!(impact, ProjectileImpact::KrulHellrazor { .. });
                    if !krul_hit && *return_to_caster && !*returning {
                        *returning = true;
                        hit_actors.clear();
                        return true;
                    }
                    return false;
                }
                true
            }
            KitEffectKind::KestrelGlimmerArrow {
                speed_per_tick,
                radius: _,
                impact_dmg,
                splash_dmg,
                splash_radius,
                splash_distance,
                arrows,
                origin,
                dir,
            } => {
                let prev = self.position;
                let next = prev.advance(self.goal, *speed_per_tick);
                self.position = next;
                let (dx, dy) = (dir[0], dir[1]);
                let ray_coords = |point: Position| {
                    let (x, y) = (point.x - origin.x, point.y - origin.y);
                    (x * dx + y * dy, (x * dy - y * dx).abs())
                };
                let (prev_along, _) = ray_coords(prev);
                let (next_along, _) = ray_coords(next);
                let mut primary: Option<(usize, f32, f32)> = None;
                for j in 0..world.entities.len() {
                    let e = &world.entities[j];
                    if e.team == self.team
                        || world.entities.hp(j) <= 0.0
                        || !matches!(e.kind, Kind::Hero | Kind::Minion | Kind::Neutral)
                    {
                        continue;
                    }
                    let (along, lateral) = ray_coords(world.entities.position(j));
                    let col_r = crate::ecs::world::basic_attack_collision_radius(e);
                    if along <= 0.0 || lateral > col_r {
                        continue;
                    }
                    let half_chord = (col_r * col_r - lateral * lateral).max(0.0).sqrt();
                    let entry = (along - half_chord).max(0.0);
                    let exit = along + half_chord;
                    if entry <= next_along
                        && exit >= prev_along
                        && primary.is_none_or(|(_, _, best_entry)| entry < best_entry)
                    {
                        primary = Some((j, along, entry));
                    }
                }
                if let Some((j, impact, _)) = primary {
                    let hit_pos = world.entities.position(j);
                    self.position = hit_pos;
                    let mut ctx = HeroKitContext::new(world, events, owner_idx);
                    let targets = ctx.enemies_in_radius(
                        *origin,
                        origin.dist(self.goal) + *splash_distance + *splash_radius,
                        false,
                    );
                    for _ in 0..*arrows {
                        ctx.deal_damage(j, *impact_dmg, DamageSchool::Weapon, 0.0, true);
                        if ctx.room.entities[j].kind == Kind::Hero {
                            let rank = ctx.room.entities.ability_ranks(owner_idx)
                                [AbilitySlot::B.idx()]
                            .max(1);
                            let refund = ctx.var(
                                "Ability__Kestrel__B",
                                rank,
                                "CooldownRefundOnAttack",
                                [1.5; 5],
                            );
                            ctx.reduce_slot_cd(AbilitySlot::B, refund);
                        }
                        ctx.deal_damage(j, *splash_dmg, DamageSchool::Crystal, 0.0, false);
                        for &sj in &targets {
                            let (along, lateral) = ray_coords(ctx.room.entities.position(sj));
                            if sj != j
                                && along > impact
                                && along <= impact + *splash_distance
                                && lateral <= *splash_radius
                            {
                                ctx.deal_damage(sj, *splash_dmg, DamageSchool::Crystal, 0.0, false);
                            }
                        }
                    }
                    return false;
                }
                next.dist(self.goal) > 0.15
            }
            KitEffectKind::PhinnHook {
                pull_duration,
                speed_per_tick,
                radius,
                damage,
                hit_actors,
            } => {
                let prev = self.position;
                let next = prev.advance(self.goal, *speed_per_tick);
                self.position = next;
                for j in 0..world.entities.len() {
                    let e = &world.entities[j];
                    if e.team == self.team
                        || world.entities.hp(j) <= 0.0
                        || !matches!(e.kind, Kind::Hero | Kind::Minion | Kind::Neutral)
                        || hit_actors.contains(&e.id)
                    {
                        continue;
                    }
                    if point_to_segment_dist(world.entities.position(j), prev, next) <= *radius {
                        hit_actors.push(e.id);
                    }
                }
                if next.dist(self.goal) > 0.15 {
                    return true;
                }
                let mut ctx = HeroKitContext::new(world, events, owner_idx);
                let caster_pos = ctx.caster_pos();
                let mut pulled_any = false;
                for id in hit_actors.iter().copied() {
                    let Some(j) = ctx.room.index(id) else {
                        continue;
                    };
                    if ctx.room.entities.hp(j) <= 0.0 {
                        continue;
                    }
                    pulled_any = true;
                    ctx.deal_damage(j, *damage, DamageSchool::Crystal, 0.0, false);
                    let dist = ctx.room.entities.position(j).dist(caster_pos);
                    ctx.pull_with_timing(
                        j,
                        caster_pos,
                        (dist - 1.5).max(0.0),
                        super::context::PullTiming::Duration(*pull_duration),
                    );
                }
                if !pulled_any && ctx.room.entities.ability_ranks(ctx.caster)[2] >= 3 {
                    ctx.reduce_slot_cd(AbilitySlot::C, 10.0);
                }
                false
            }
            KitEffectKind::GroundZone {
                ability_slot,
                zone_kind,
                radius,
                ticks_interval,
                next_tick,
                end_tick,
                tick_damage,
                tick_heal,
                school,
                slow_pct,
                ally_speed_bonus,
                end_damage,
                end_root_ticks,
                end_stun_ticks,
                drift_dx,
                drift_dy,
                follow_caster,
                minion_mult,
                applies_mark,
            } => {
                if self.child.is_some_and(|visual| tick < visual.visible_from) {
                    return true;
                }
                if *follow_caster {
                    self.position = world.entities.position(owner_idx);
                } else if *drift_dx != 0.0 || *drift_dy != 0.0 {
                    self.position = clamp_map_pos(Position {
                        x: self.position.x + *drift_dx,
                        y: self.position.y + *drift_dy,
                    });
                }
                let center = self.position;
                let slot = slot_from_idx(*ability_slot);
                let mut ctx = HeroKitContext::new(world, events, owner_idx);
                if *ally_speed_bonus > 0.0 {
                    let allies = ctx.allies_in_radius(center, *radius, true, true);
                    for a in allies {
                        ctx.add_buff_ticks(a, BuffStatKind::MoveSpeedFlat, *ally_speed_bonus, 3);
                    }
                }
                if *slow_pct > 0.0 {
                    let enemies = ctx.enemies_in_radius(center, *radius, false);
                    for e in enemies {
                        ctx.apply_slow_ticks(e, *slow_pct, 3);
                    }
                }
                if tick >= *next_tick {
                    // Drifting Dark requires this post-cast balance to pulse.
                    // The rank-five cast window leaves 10 energy and no field.
                    // This is a compatibility threshold, not a native upkeep cost.
                    const DARK_FIELD_MIN_ENERGY: f32 = 12.5;
                    if *zone_kind == ZoneKind::SamuelDriftingDark
                        && ctx.resource() < DARK_FIELD_MIN_ENERGY
                    {
                        return false;
                    }
                    if *zone_kind == ZoneKind::RonaRedMist {
                        if ctx.room.is_aral_lane() {
                            return crate::heroes::kits::red_mist::pulse(
                                &mut ctx, next_tick, *radius,
                            );
                        }
                        ctx.pulse_rona_fortification(tick);
                        let (_, cost) = crate::heroes::kits::red_mist::active_interval(&ctx);
                        if !ctx.spend_resource(cost) {
                            ctx.finish_rona_whirlwind();
                            return false;
                        }
                    }
                    *next_tick = tick + (*ticks_interval).max(1);
                    let per_tick = (*tick_damage)
                        * ((*ticks_interval).max(1) as f32 / TICK_HZ as f32)
                        * ctx.talent_dmg_mult(slot);
                    if per_tick > 0. {
                        let eff_dmg = per_tick;
                        let celeste_star = *zone_kind == ZoneKind::CelesteStar;
                        let enemies: Vec<usize> = if celeste_star {
                            let team = ctx.caster_team();
                            (0..ctx.room.entities.len())
                                .filter(|&j| {
                                    let e = &ctx.room.entities[j];
                                    e.team != team
                                        && ctx.room.entities.hp(j) > 0.0
                                        && !ctx.room.is_untargetable(j)
                                        && !ctx.room.structure_protected(e)
                                        && matches!(
                                            e.kind,
                                            Kind::Hero
                                                | Kind::Minion
                                                | Kind::Neutral
                                                | Kind::Tower
                                                | Kind::Armory
                                                | Kind::Crystal
                                        )
                                        && ctx.room.entities.position(j).dist(center) <= *radius
                                })
                                .collect()
                        } else {
                            ctx.enemies_in_radius(center, *radius, false)
                        };
                        for e in enemies {
                            let kind = ctx.room.entities[e].kind;
                            let is_hero = kind == Kind::Hero;
                            let is_structure =
                                matches!(kind, Kind::Tower | Kind::Armory | Kind::Crystal);
                            let d = if is_hero || (celeste_star && is_structure) {
                                eff_dmg
                            } else {
                                eff_dmg * *minion_mult
                            };
                            if celeste_star {
                                ctx.deal_damage_with_effect(
                                    e,
                                    d,
                                    *school,
                                    0.0,
                                    false,
                                    crate::ImpactEffect::CelesteYoungStar,
                                );
                            } else {
                                ctx.deal_damage(e, d, *school, 0.0, false);
                            }
                            if *zone_kind == ZoneKind::SamuelDriftingDark {
                                let rank = ctx.room.entities.ability_ranks(ctx.caster)[1].max(1);
                                let v = ctx.vars("Ability__Samuel__B", rank);
                                let hps = if is_hero {
                                    v.var_cp(
                                        "Dark Field HPS Per Target",
                                        [2., 4., 6., 8., 10.],
                                        0.1,
                                    )
                                } else {
                                    v.var_cp("Dark Field HPS Per Minion", [1., 2., 3., 4., 5.], 0.1)
                                };
                                ctx.heal_unit(
                                    ctx.caster,
                                    hps * *ticks_interval as f32 / TICK_HZ as f32,
                                );
                            }
                            if let Some((m, add, dur)) = applies_mark {
                                ctx.add_mark_ticks(e, *m, *add, 10, *dur);
                            }
                        }
                    }
                    if *tick_heal > 0.0 {
                        let heal_amt = (*tick_heal)
                            * ((*ticks_interval).max(1) as f32 / TICK_HZ as f32)
                            * ctx.talent_heal_mult(slot);
                        let allies = ctx.allies_in_radius(center, *radius, true, true);
                        for a in allies {
                            ctx.heal_unit(a, heal_amt);
                        }
                    }
                }
                if tick >= *end_tick {
                    if *end_damage > 0.0 || *end_root_ticks > 0 || *end_stun_ticks > 0 {
                        let enemies = ctx.enemies_in_radius(center, *radius, false);
                        let dmg = *end_damage * ctx.talent_dmg_mult(slot);
                        for e in enemies {
                            if dmg > 0.0 {
                                let m = if ctx.room.entities[e].kind == Kind::Hero {
                                    1.0
                                } else {
                                    *minion_mult
                                };
                                ctx.deal_damage(e, dmg * m, *school, 0.0, false);
                            }
                            if *end_root_ticks > 0 {
                                ctx.apply_root_ticks(e, *end_root_ticks);
                            }
                            if *end_stun_ticks > 0 {
                                ctx.apply_stun_ticks(e, *end_stun_ticks);
                            }
                            if *zone_kind == ZoneKind::WarhawkGrenade {
                                ctx.pull_toward(e, center, 2.5);
                            }
                        }
                    }
                    return false;
                }
                true
            }
            KitEffectKind::YlvaDetonation {
                impact_tick,
                end_tick,
                radius,
                damage,
                root_ticks,
            } => {
                if tick == *impact_tick {
                    let mut ctx = HeroKitContext::new(world, events, owner_idx);
                    crate::heroes::kits::ylva::explode(
                        &mut ctx,
                        self.position,
                        *radius,
                        *damage,
                        *root_ticks,
                    );
                }
                tick < *end_tick
            }
            KitEffectKind::TrapZone {
                ability_slot,
                armed_at,
                end_tick,
                trigger_radius,
                blast_radius,
                damage,
                school,
                root_ticks,
                stun_ticks,
                slow_pct,
                reveals,
                detonate_on_caster_damage,
            } => {
                if tick >= *end_tick {
                    return false;
                }
                if tick < *armed_at {
                    return true;
                }
                let center = self.position;
                let triggered = (0..world.entities.len()).any(|j| {
                    let e = &world.entities[j];
                    let trigger = if *detonate_on_caster_damage {
                        world
                            .entities
                            .hero_kit(j)
                            .and_then(|k| k.marks.get(&marks::KESTREL_TRAP_TRIGGER))
                            .is_some_and(|mark| {
                                mark.source_id == self.owner_id
                                    && mark.until > tick
                                    && mark.until.saturating_sub(2) >= *armed_at
                            })
                    } else {
                        world.entities.hp(j) > 0.0
                    };
                    e.team != self.team
                        && e.kind == Kind::Hero
                        && trigger
                        && world.entities.position(j).dist(center) <= *trigger_radius
                });
                if !triggered {
                    return true;
                }
                let slot = slot_from_idx(*ability_slot);
                let mut ctx = HeroKitContext::new(world, events, owner_idx);
                if ctx.caster_type() == EntityTemplate::Ylva.as_raw() && slot == AbilitySlot::C {
                    let rank = ctx.room.entities.ability_ranks(owner_idx)[2].max(1);
                    let delay = ctx
                        .vars("Ability__Ylva__C", rank)
                        .var3("ExplosionDelay", [0.7; 3]);
                    if ctx.room.is_aral_lane() {
                        // Keep the original child alive through the fuse and
                        // the five-second 1054 tail (ARAL 07 #49950..51183).
                        let impact_tick = tick + seconds_to_ticks(delay);
                        let end_tick = impact_tick + 5 * TICK_HZ;
                        if let Some(visual) = &mut self.child {
                            visual.until = end_tick;
                        }
                        self.kind = KitEffectKind::YlvaDetonation {
                            impact_tick,
                            end_tick,
                            radius: *blast_radius,
                            damage: *damage,
                            root_ticks: *root_ticks,
                        };
                        return true;
                    }
                    ctx.spawn_effect(
                        KitEffectKind::delayed_blast(
                            *ability_slot,
                            tick + seconds_to_ticks(delay),
                            *blast_radius,
                            *damage,
                            *school,
                        )
                        .with_cc(*stun_ticks, *root_ticks, 0),
                        center,
                        center,
                    );
                    return false;
                }
                let dmg = *damage * ctx.talent_dmg_mult(slot);
                let petal_knockback = ctx.room.entities[owner_idx].type_id == 246
                    && slot == AbilitySlot::A
                    && ctx.talent_special() != TalentSpecial::PetalSeedHeavyNoKnockback;
                let enemies = ctx.enemies_in_radius(center, *blast_radius, false);
                for e in enemies {
                    ctx.deal_damage(e, dmg, *school, 0.0, false);
                    if petal_knockback {
                        ctx.knockback(e, center, 2.0, 0.0);
                    }
                    if *root_ticks > 0 {
                        ctx.apply_root_ticks(e, *root_ticks);
                    }
                    if *stun_ticks > 0 {
                        ctx.apply_stun_ticks(e, *stun_ticks);
                    }
                    if *slow_pct > 0.0 {
                        ctx.apply_slow_ticks(e, *slow_pct, TICK_HZ * 2);
                    }
                    if *reveals {
                        ctx.room.apply_true_sight_reveal(e, tick + TICK_HZ * 3);
                    }
                }
                false
            }
            KitEffectKind::SegmentBarrier {
                ability_slot,
                armed_at,
                end_tick,
                end_pos,
                radius,
                is_ring_arena,
                dps_or_hit_damage,
                school,
                stun_ticks,
                silence_ticks,
                slow_pct,
                next_tick,
                struck_recently,
            } => {
                if tick >= *end_tick {
                    return false;
                }
                if *is_ring_arena
                    && world.entities.position(owner_idx).dist(self.position) > *radius + 0.5
                {
                    return false;
                }
                if tick < *armed_at {
                    return true;
                }
                struck_recently.retain(|(_, until)| *until > tick);
                let start_pos = self.position;
                let end_p = *end_pos;
                let rad = *radius;
                let ring = *is_ring_arena;
                let slot = slot_from_idx(*ability_slot);
                let mut ctx = HeroKitContext::new(world, events, owner_idx);
                let mut crossed = Vec::new();
                for j in 0..ctx.room.entities.len() {
                    let e = &ctx.room.entities[j];
                    if e.team == self.team || ctx.room.entities.hp(j) <= 0.0 || e.kind != Kind::Hero
                    {
                        continue;
                    }
                    if struck_recently.iter().any(|(id, _)| *id == e.id) {
                        continue;
                    }
                    let pos = ctx.room.entities.position(j);
                    let hit = if ring {
                        let d = pos.dist(start_pos);
                        (d - rad).abs() <= 0.9
                    } else {
                        point_to_segment_dist(pos, start_pos, end_p) <= TRIPWIRE_HIT_RADIUS
                    };
                    if hit {
                        crossed.push(j);
                    }
                }
                let do_dmg_tick = tick >= *next_tick;
                if do_dmg_tick {
                    *next_tick = tick + TICK_HZ / 2;
                }
                for j in crossed {
                    let eid = ctx.room.entities[j].id;
                    if *dps_or_hit_damage > 0.0 && (*stun_ticks > 0 || do_dmg_tick) {
                        let dmg = *dps_or_hit_damage * ctx.talent_dmg_mult(slot);
                        ctx.deal_damage(j, dmg, *school, 0.0, false);
                    }
                    if *stun_ticks > 0 {
                        ctx.apply_stun_ticks(j, *stun_ticks);
                        struck_recently.push((eid, tick + TICK_HZ * 2));
                    }
                    if *silence_ticks > 0 {
                        ctx.apply_silence_ticks(j, *silence_ticks);
                        struck_recently.push((eid, tick + TICK_HZ));
                    }
                    if *slow_pct > 0.0 {
                        ctx.apply_slow_ticks(j, *slow_pct, TICK_HZ);
                    }
                }
                true
            }
            KitEffectKind::DashMotion {
                ability_slot,
                start,
                start_tick,
                end_tick,
                invuln,
                unstoppable,
                path_radius,
                path_damage,
                rose_crystal,
                arrival_radius,
                arrival_damage,
                school,
                slow_pct,
                slow_ticks,
                stun_ticks,
                knockback_dist,
                applies_mark,
                hit_actors,
                superseded,
            } => {
                let total = (*end_tick).saturating_sub(*start_tick).max(1);
                let elapsed = tick.saturating_sub(*start_tick).min(total);
                let frac = elapsed as f32 / total as f32;
                let target_pos = Position {
                    x: start.x + (self.goal.x - start.x) * frac,
                    y: start.y + (self.goal.y - start.y) * frac,
                };
                if !*superseded && world.bulwark_blocks_leap(owner_idx, target_pos) {
                    world.interrupt_at_bulwark(owner_idx, *end_tick, events);
                    return false;
                }
                let leap = world.is_aral_lane()
                    && slot_from_idx(*ability_slot) == AbilitySlot::C
                    && matches!(
                        EntityTemplate::from_raw(world.entities[owner_idx].type_id),
                        Some(EntityTemplate::Blackfeather | EntityTemplate::Inara)
                    );
                if !*superseded
                    && (leap
                        || world.spell_motion_clear(world.entities.position(owner_idx), target_pos))
                {
                    world.place_spell_actor(owner_idx, target_pos, events);
                }
                let cur_pos = world.entities.position(owner_idx);
                // The tracked dash detonates at the actual landing, including
                // interruptions. The immutable origin lives in start.
                self.position = cur_pos;
                let slot = slot_from_idx(*ability_slot);
                let mut ctx = HeroKitContext::new(world, events, owner_idx);
                if *invuln {
                    ctx.set_untargetable(owner_idx, 0.15);
                }
                if *unstoppable {
                    ctx.set_unstoppable(owner_idx, 0.15);
                }
                if *path_damage > 0.0 || *slow_ticks > 0 && *slow_pct > 0.0 {
                    let mult = ctx.talent_dmg_mult(slot);
                    let triggers_basic = ctx.caster_type() == EntityTemplate::Blackfeather.as_raw()
                        && slot == AbilitySlot::C;
                    let enemies = ctx.enemies_in_radius(cur_pos, *path_radius, false);
                    for j in enemies {
                        let id = ctx.room.entities[j].id;
                        if !hit_actors.contains(&id) {
                            hit_actors.push(id);
                            if let Some(crystal) = *rose_crystal
                                && ctx.room.entities[j].kind == Kind::Minion
                            {
                                crate::heroes::kits::rose_minion_contact(
                                    &mut ctx,
                                    j,
                                    *path_damage - crystal,
                                    crystal,
                                    mult,
                                );
                            } else {
                                ctx.deal_damage(
                                    j,
                                    *path_damage * mult,
                                    *school,
                                    0.0,
                                    triggers_basic,
                                );
                            }
                            if *slow_ticks > 0 && *slow_pct > 0.0 {
                                ctx.apply_slow_ticks(j, *slow_pct, *slow_ticks);
                            }
                            if let Some((m, add, dur)) = applies_mark {
                                ctx.add_mark_ticks(j, *m, *add, 10, *dur);
                            }
                        }
                    }
                }
                if tick >= *end_tick {
                    if slot == AbilitySlot::C
                        && ctx.caster_type() == EntityTemplate::Blackfeather.as_raw()
                    {
                        let rank = ctx.room.entities.ability_ranks(owner_idx)[slot.idx()];
                        let vars = ctx.vars("Ability__Blackfeather__C", rank.max(1));
                        let speed = vars.var("MoveSpeedMagnitude", [0.5; 5]);
                        let duration = vars.var("MoveSpeedDuration", [1.; 5]);
                        ctx.add_buff(owner_idx, BuffStatKind::RoseOffensiveSpeed, speed, duration);
                    }
                    if slot == AbilitySlot::A
                        && ctx.caster_type() == EntityTemplate::Glaive.as_raw()
                    {
                        crate::heroes::kits::glaive::land(&mut ctx);
                    }
                    if *arrival_damage > 0.0 || *stun_ticks > 0 || *knockback_dist > 0.0 {
                        let mult = ctx.talent_dmg_mult(slot);
                        let enemies = ctx.enemies_in_radius(cur_pos, *arrival_radius, false);
                        for j in enemies {
                            let id = ctx.room.entities[j].id;
                            if *arrival_damage > 0.0 && !hit_actors.contains(&id) {
                                hit_actors.push(id);
                                ctx.deal_damage(j, *arrival_damage * mult, *school, 0.0, false);
                            }
                            if *stun_ticks > 0 && ctx.room.entities[j].kind == Kind::Hero {
                                ctx.apply_stun_ticks(j, *stun_ticks);
                            }
                            if *slow_ticks > 0 && *slow_pct > 0.0 {
                                ctx.apply_slow_ticks(j, *slow_pct, *slow_ticks);
                            }
                            if *knockback_dist > 0.0 {
                                ctx.knockback(j, cur_pos, *knockback_dist, 0.0);
                            }
                        }
                    }
                    return false;
                }
                true
            }
            KitEffectKind::ChannelBeam {
                ability_slot,
                target_id,
                cadence,
                end_tick,
                range,
                width,
                tick_damage,
                tick_heal,
                school,
                lock_caster: _,
                slow_pct,
                stun_target,
                global_all_heroes,
                shield_pierce,
                structure_mult,
                minion_mult,
            } => {
                if tick >= *end_tick {
                    return false;
                }
                let slot = slot_from_idx(*ability_slot);
                let status = world.entities.status(owner_idx);
                let kit_cc = world.entities.hero_kit(owner_idx).is_some_and(|k| {
                    tick < k.fear_until || tick < k.sleep_until || tick < k.taunt_until
                });
                let recalling = self
                    .owner_id
                    .checked_sub(1)
                    .and_then(|s| usize::try_from(s).ok())
                    .and_then(|s| world.state.recall_states.get(s))
                    .is_some_and(Option::is_some);
                if world.entities.hp(owner_idx) <= 0.
                    || world.entities.is_rebooting(owner_idx)
                    || status.stun.active(tick)
                    || status.silence.active(tick)
                    || kit_cc
                    || world.entities.cast(owner_idx).is_some()
                    || recalling
                {
                    events.push(
                        crate::CombatEvent::CastCancelled {
                            source: self.owner_id,
                            slot,
                        }
                        .into(),
                    );
                    return false;
                }
                let Some((interval, seconds)) = cadence.pulse(tick, *end_tick) else {
                    return true;
                };
                let origin = world.entities.position(owner_idx);
                // A point cast sets the direction. A close aim must not
                // shorten the beam, or reverse it as Skaarf walks past it.
                let (dx, dy) = dir_between(self.position, self.goal);
                let direction = [dx, dy];
                let end_pt = Position {
                    x: origin.x + dx * *range,
                    y: origin.y + dy * *range,
                };
                events.push(
                    crate::CombatEvent::ChannelPulse {
                        source: self.owner_id,
                        slot,
                        origin,
                        direction,
                    }
                    .into(),
                );
                let mut ctx = HeroKitContext::new(world, events, owner_idx);
                let dmg_mult = ctx.talent_dmg_mult(slot);
                let per_tick_dmg = *tick_damage * seconds * dmg_mult;

                if *target_id != 0 {
                    if let Some(tj) = ctx.room.index(*target_id) {
                        if *tick_heal > 0.0 {
                            let heal_amt = *tick_heal * seconds * ctx.talent_heal_mult(slot);
                            ctx.heal_unit(tj, heal_amt);
                        }
                        if per_tick_dmg > 0.0 {
                            ctx.deal_damage(tj, per_tick_dmg, *school, *shield_pierce, false);
                        }
                        if *stun_target {
                            if ctx.room.entities.status(tj).blocks_debuffs(tick) {
                                // Koshka C cancels if stun blocked by Reflex Block.
                                return false;
                            }
                            ctx.apply_stun_ticks(tj, interval + 1);
                        }
                    } else {
                        return false;
                    }
                    return true;
                }

                if *global_all_heroes {
                    let targets: Vec<usize> = (0..ctx.room.entities.len())
                        .filter(|&j| {
                            let e = &ctx.room.entities[j];
                            e.team != self.team
                                && ctx.room.entities.hp(j) > 0.0
                                && e.kind == Kind::Hero
                        })
                        .collect();
                    for j in targets {
                        ctx.deal_damage(j, per_tick_dmg, *school, *shield_pierce, false);
                    }
                    return true;
                }

                let skaarf_breath =
                    ctx.caster_type() == EntityTemplate::Skaarf.as_raw() && slot == AbilitySlot::C;
                if skaarf_breath {
                    crate::heroes::kits::skaarf::ignite(&mut ctx, origin, end_pt, *width);
                }
                let mut hits = Vec::new();
                for j in 0..ctx.room.entities.len() {
                    let e = &ctx.room.entities[j];
                    if e.team == self.team || ctx.room.entities.hp(j) <= 0.0 {
                        continue;
                    }
                    if point_to_segment_dist(ctx.room.entities.position(j), origin, end_pt)
                        <= *width
                    {
                        hits.push(j);
                    }
                }
                for j in hits {
                    let mult = match ctx.room.entities[j].kind {
                        Kind::Hero => 1.0,
                        Kind::Tower | Kind::Armory | Kind::Crystal => *structure_mult,
                        _ => *minion_mult,
                    };
                    if per_tick_dmg > 0.0 {
                        ctx.deal_damage(j, per_tick_dmg * mult, *school, *shield_pierce, false);
                        if skaarf_breath
                            && matches!(
                                ctx.room.entities[j].kind,
                                Kind::Hero | Kind::Minion | Kind::Neutral
                            )
                        {
                            crate::heroes::kits::skaarf::burn(&mut ctx, j);
                        }
                    }
                    if *slow_pct > 0.0 {
                        ctx.apply_slow_ticks(j, *slow_pct, interval + 2);
                    }
                }
                true
            }
            KitEffectKind::SummonPet(pet) => pet.advance(world, events, owner_idx),
            KitEffectKind::Tether {
                required_mark,
                ability_slot: _,
                target_id,
                anchor_pos,
                break_range,
                dps_pct_hp,
                break_damage,
                break_stun_ticks,
                anchor_follows_caster,
                next_tick,
                end_tick,
            } => {
                let Some(tj) =
                    world.tether_recipient(self.owner_id, *target_id, *required_mark, *end_tick)
                else {
                    return false;
                };
                if *anchor_follows_caster {
                    *anchor_pos = world.entities.position(owner_idx);
                }
                let dist = world.entities.position(tj).dist(*anchor_pos);
                if dist > *break_range {
                    let mut ctx = HeroKitContext::new(world, events, owner_idx);
                    if let Some(kind) = required_mark {
                        ctx.consume_mark(tj, *kind);
                    }
                    if *break_damage > 0.0 {
                        ctx.deal_damage(tj, *break_damage, DamageSchool::Crystal, 0.0, false);
                    }
                    if *break_stun_ticks > 0 {
                        ctx.apply_stun_ticks(tj, *break_stun_ticks);
                    }
                    return false;
                }
                if *dps_pct_hp > 0.0 && tick >= *next_tick {
                    *next_tick = tick + TICK_HZ / 2;
                    let max_hp = world.entities.max_hp(tj);
                    let dmg = max_hp * *dps_pct_hp * 0.5;
                    let mut ctx = HeroKitContext::new(world, events, owner_idx);
                    ctx.deal_damage(tj, dmg, DamageSchool::Crystal, 0.0, false);
                }
                true
            }
            KitEffectKind::Attachment {
                ability_slot: _,
                host_id,
                is_devour,
                dps,
                end_damage,
                end_radius,
                school,
                next_tick,
                end_tick,
            } => {
                let Some(hj) = world.index(*host_id) else {
                    return false;
                };
                if world.entities.hp(hj) <= 0.0 {
                    return false;
                }
                if *is_devour {
                    let belly_pos = world.entities.position(owner_idx);
                    let caught_at = world.entities.position(hj);
                    world.place_spell_actor(hj, belly_pos, events);
                    let swallowed_at = world.entities.position(hj);
                    // Later ticks only carry the victim at walking pace. The
                    // swallow itself is a jump, so clients need its landing.
                    let announce = !world.is_aral_lane()
                        && caught_at.dist(swallowed_at) > DEVOUR_SNAP_DISTANCE;
                    let mut ctx = HeroKitContext::new(world, events, owner_idx);
                    if announce {
                        ctx.emit_forced_move(
                            *host_id,
                            crate::ForcedMoveKind::Blink,
                            caught_at,
                            swallowed_at,
                            0.0,
                            0.0,
                            0.0,
                        );
                    }
                    ctx.apply_stun_ticks(hj, 2);
                    ctx.apply_silence_ticks(hj, 2);
                } else {
                    let host_pos = world.entities.position(hj);
                    world.place_spell_actor(owner_idx, host_pos, events);
                    let mut ctx = HeroKitContext::new(world, events, owner_idx);
                    ctx.set_untargetable(owner_idx, 0.15);
                }
                if *dps > 0.0 && tick >= *next_tick {
                    *next_tick = tick + TICK_HZ / 2;
                    let mut ctx = HeroKitContext::new(world, events, owner_idx);
                    let dot_school = if *is_devour {
                        *school
                    } else {
                        DamageSchool::Crystal
                    };
                    ctx.deal_damage(hj, *dps * 0.5, dot_school, 0.0, false);
                }
                if tick >= *end_tick {
                    if *is_devour {
                        let mut ctx = HeroKitContext::new(world, events, owner_idx);
                        ctx.consume_mark(owner_idx, marks::GRUMPJAW_EATING);
                        ctx.consume_mark(hj, marks::GRUMPJAW_EATEN);
                    }
                    if *end_damage > 0.0 {
                        let center = world.entities.position(owner_idx);
                        let mut ctx = HeroKitContext::new(world, events, owner_idx);
                        for j in ctx.enemies_in_radius(center, (*end_radius).max(1.5), false) {
                            ctx.deal_damage(j, *end_damage, *school, 0.0, false);
                        }
                    }
                    return false;
                }
                true
            }
            KitEffectKind::OverTime(effect) => {
                effect.advance(&mut HeroKitContext::new(world, events, owner_idx))
            }
        }
    }
}

impl<'a, 'w> HeroKitContext<'a, 'w> {
    // A positive authored value is already in world units or seconds. The
    // generic primitive defaults only apply to unparameterized effects or
    // missing/invalid measurements.
    pub(crate) fn effect_measure(
        &self,
        ability: &str,
        rank: u8,
        spec: ValueSpec,
        default_min: f32,
    ) -> f32 {
        spec.measure(default_min, |spec| self.eval_var(ability, rank, spec))
    }

    /// Execute a slice of declarative effects for this ability.
    pub(crate) fn exec_primitives(
        &mut self,
        ability_id: &str,
        slot: AbilitySlot,
        rank: u8,
        target: CastTarget,
        effects: &[PrimitiveEffect],
    ) {
        for &effect in effects {
            self.exec_one_primitive(ability_id, slot, rank, target, effect);
        }
    }

    fn exec_one_primitive(
        &mut self,
        ability_id: &str,
        slot: AbilitySlot,
        rank: u8,
        target: CastTarget,
        effect: PrimitiveEffect,
    ) {
        let dmg_mult = self.talent_dmg_mult(slot);
        let barrier_mult = self.talent_barrier_mult(slot);
        let heal_mult = self.talent_heal_mult(slot);
        let origin = self.caster_pos();
        match effect {
            PrimitiveEffect::TargetedStrike {
                route,
                damage,
                school,
                bonus_if_marked,
                triggers_basic_effects,
                resets_attack_cd,
                stun_seconds,
                slow_pct,
                slow_seconds,
            } => {
                if resets_attack_cd {
                    self.reset_attack_cd();
                }
                if let Some(tj) = self.resolve_target_idx(target) {
                    let mut raw = self.eval_var(ability_id, rank, damage) * dmg_mult;
                    if let Some((mk, extra)) = bonus_if_marked
                        && self.mark_stacks(tj, mk.id()) > 0
                    {
                        raw += self.eval_var(ability_id, rank, extra) * dmg_mult;
                    }
                    let tv = self.room.entities.vitals(tj);
                    let actual_raw = match school {
                        DamageKind::PercentMaxHp => tv.max_hp * raw,
                        DamageKind::PercentMissingHp => (tv.max_hp - tv.hp).max(0.0) * raw,
                        DamageKind::PercentCurrentHp => tv.hp * raw,
                        _ => raw,
                    };
                    let slow = self.eval_var(ability_id, rank, slow_pct);
                    let slow_sec = self.eval_var(ability_id, rank, slow_seconds);
                    let strike = super::strike::Strike {
                        damage: actual_raw,
                        school: school.school(),
                        basic: triggers_basic_effects,
                        stun: self.eval_var(ability_id, rank, stun_seconds),
                        strength: slow,
                        duration: slow_sec,
                    };
                    strike.deliver(self, slot, tj, route);
                }
            }
            PrimitiveEffect::SkillshotProjectile {
                damage,
                school,
                range,
                speed,
                radius,
                piercing,
                return_to_caster,
                repeat_hit_mult,
                splash_damage,
                splash_radius,
                stun_seconds,
                root_seconds,
                silence_seconds,
                slow_pct,
                slow_seconds,
                minion_mult,
                resets_cast_cd_on_hit,
                applies_mark,
                destroys_enemy_projectiles,
            } => {
                let r = self.effect_measure(ability_id, rank, range, 1.0);
                let goal = self.resolve_target_pos(target, r);
                let mojo = self.caster_type() == EntityTemplate::Baptiste.as_raw()
                    && slot == AbilitySlot::A;
                let (dx, dy) = dir_between(origin, goal);
                let end = if mojo {
                    goal
                } else {
                    clamp_map_pos(Position {
                        x: origin.x + dx * r,
                        y: origin.y + dy * r,
                    })
                };
                let spd = self.effect_measure(ability_id, rank, speed, 5.0) / TICK_HZ as f32;
                let rad =
                    self.effect_measure(ability_id, rank, radius, if mojo { 0. } else { 0.6 });
                let raw_dmg = self.eval_var(ability_id, rank, damage);
                let splash = splash_damage.map_or(0.0, |s| self.eval_var(ability_id, rank, s));
                let stun_t = seconds_to_ticks(self.eval_var(ability_id, rank, stun_seconds));
                let root_t = seconds_to_ticks(self.eval_var(ability_id, rank, root_seconds));
                let sil_t = seconds_to_ticks(self.eval_var(ability_id, rank, silence_seconds));
                let slow_p = self.eval_var(ability_id, rank, slow_pct);
                let slow_t = seconds_to_ticks(self.eval_var(ability_id, rank, slow_seconds));
                let mark = applies_mark.map(|(m, add, sec)| (m.id(), add, seconds_to_ticks(sec)));
                let shot = KitEffectKind::Projectile {
                    ability_slot: slot.idx() as u8,
                    rank,
                    speed_per_tick: spd,
                    radius: rad,
                    damage: raw_dmg,
                    school: school.school(),
                    piercing,
                    returning: false,
                    return_to_caster,
                    repeat_mult: repeat_hit_mult,
                    splash_damage: splash,
                    splash_radius,
                    stun_ticks: stun_t,
                    root_ticks: root_t,
                    silence_ticks: sil_t,
                    slow_pct: slow_p,
                    slow_ticks: slow_t,
                    minion_mult,
                    resets_cd_on_hit: resets_cast_cd_on_hit,
                    applies_mark: mark,
                    destroys_projectiles: destroys_enemy_projectiles,
                    impact: ProjectileImpact::Standard,
                    hit_actors: Vec::new(),
                };
                if mojo {
                    crate::heroes::kits::baptiste::throw_mojo(self, shot, origin, end);
                } else {
                    self.spawn_effect(shot, origin, end);
                }
            }
            PrimitiveEffect::GroundAoE {
                radius,
                duration,
                ticks_per_sec,
                dps,
                hps,
                school,
                slow_pct,
                end_damage,
                end_root_seconds,
                end_stun_seconds,
                drifts_toward_aim,
                minion_mult,
                applies_mark,
                zone_kind,
            } => {
                let rad = self.effect_measure(ability_id, rank, radius, 1.0);
                let dur = self.effect_measure(ability_id, rank, duration, 0.2);
                let center = self.resolve_target_pos(target, 20.0);
                let interval = (TICK_HZ as f32 / ticks_per_sec.max(1.0)).round().max(1.0) as u64;
                let (drift_dx, drift_dy) = if drifts_toward_aim {
                    let (dx, dy) = dir_between(origin, center);
                    (dx * 0.1, dy * 0.1)
                } else {
                    (0.0, 0.0)
                };
                self.spawn_effect(
                    KitEffectKind::GroundZone {
                        ability_slot: slot.idx() as u8,
                        zone_kind,
                        radius: rad,
                        ticks_interval: interval,
                        next_tick: self.tick,
                        end_tick: self.tick + seconds_to_ticks(dur),
                        tick_damage: self.eval_var(ability_id, rank, dps),
                        tick_heal: self.eval_var(ability_id, rank, hps),
                        school: school.school(),
                        slow_pct: self.eval_var(ability_id, rank, slow_pct),
                        ally_speed_bonus: 0.0,
                        end_damage: end_damage.map_or(0.0, |v| self.eval_var(ability_id, rank, v)),
                        end_root_ticks: seconds_to_ticks(self.eval_var(
                            ability_id,
                            rank,
                            end_root_seconds,
                        )),
                        end_stun_ticks: seconds_to_ticks(self.eval_var(
                            ability_id,
                            rank,
                            end_stun_seconds,
                        )),
                        drift_dx,
                        drift_dy,
                        follow_caster: false,
                        minion_mult,
                        applies_mark: applies_mark
                            .map(|(m, add, sec)| (m.id(), add, seconds_to_ticks(sec))),
                    },
                    center,
                    center,
                );
            }
            PrimitiveEffect::DelayedBlast {
                delay,
                radius,
                inner_radius,
                damage,
                outer_mult,
                school,
                stun_seconds,
                root_seconds,
                sleep_seconds,
                slow_pct,
                slow_seconds,
                reveal_seconds,
                bonus_if_marked,
                minion_mult,
                applies_mark,
            } => {
                let mut delay_sec = self.eval_var(ability_id, rank, delay);
                if let Some(speed_bonus) = self.talent_mod("SPEED")
                    && speed_bonus > 0.0
                {
                    delay_sec /= 1.0 + speed_bonus;
                }
                let d_ticks = seconds_to_ticks(delay_sec);
                let center = self.resolve_target_pos(target, 200.0);
                self.spawn_effect(
                    KitEffectKind::DelayedBlast {
                        ability_slot: slot.idx() as u8,
                        release_tick: self.tick + d_ticks,
                        radius: self.effect_measure(ability_id, rank, radius, 1.0),
                        inner_radius,
                        damage: self.eval_var(ability_id, rank, damage),
                        outer_mult,
                        school: school.school(),
                        stun_ticks: seconds_to_ticks(self.eval_var(ability_id, rank, stun_seconds)),
                        root_ticks: seconds_to_ticks(self.eval_var(ability_id, rank, root_seconds)),
                        sleep_ticks: seconds_to_ticks(self.eval_var(
                            ability_id,
                            rank,
                            sleep_seconds,
                        )),
                        sleep_unwaking: false,
                        slow_pct: self.eval_var(ability_id, rank, slow_pct),
                        slow_ticks: seconds_to_ticks(self.eval_var(ability_id, rank, slow_seconds)),
                        reveal_ticks: seconds_to_ticks(reveal_seconds),
                        bonus_mark: bonus_if_marked.map(|(m, mult)| (m.id(), mult)),
                        minion_mult,
                        applies_mark: applies_mark
                            .map(|(m, add, sec)| (m.id(), add, seconds_to_ticks(sec))),
                    },
                    center,
                    center,
                );
            }
            PrimitiveEffect::ConeWave {
                range,
                half_angle_deg,
                damage,
                school,
                multi_bolts,
                extra_hit_mult,
                slow_pct,
                slow_seconds,
                stun_seconds,
                fear_seconds,
                silence_seconds,
                knockback_dist,
                reveal_seconds,
                minion_mult,
                applies_mark,
            } => {
                let r = self.effect_measure(ability_id, rank, range, 1.0);
                let aim = self.resolve_target_pos(target, r);
                use super::context::{Cone, Coverage};
                let cone = Cone::wave(origin, aim, r, half_angle_deg);
                let raw = self.eval_var(ability_id, rank, damage) * dmg_mult;
                let total_mult = if multi_bolts > 1 {
                    1.0 + f32::from(multi_bolts - 1) * extra_hit_mult
                } else {
                    1.0
                };
                let hits = cone.victims(self, Coverage::Units);
                let stun = self.eval_var(ability_id, rank, stun_seconds);
                let fear = self.eval_var(ability_id, rank, fear_seconds);
                let sil = self.eval_var(ability_id, rank, silence_seconds);
                let slow_p = self.eval_var(ability_id, rank, slow_pct);
                let slow_s = self.eval_var(ability_id, rank, slow_seconds);
                for j in hits {
                    let is_hero = self.room.entities[j].kind == Kind::Hero;
                    let mult = if is_hero { 1.0 } else { minion_mult };
                    self.deal_damage(j, raw * total_mult * mult, school.school(), 0.0, false);
                    if stun > 0.0 && is_hero {
                        self.apply_stun(j, stun);
                    }
                    if fear > 0.0 && is_hero {
                        self.apply_fear(j, fear);
                    }
                    if sil > 0.0 {
                        self.apply_silence(j, sil);
                    }
                    if slow_p > 0.0 && slow_s > 0.0 {
                        self.apply_slow(j, slow_p, slow_s);
                    }
                    if knockback_dist > 0.0 && is_hero {
                        self.knockback(j, origin, knockback_dist, 0.0);
                    }
                    if reveal_seconds > 0.0 {
                        self.apply_reveal(j, reveal_seconds);
                    }
                    if let Some((m, add, sec)) = applies_mark {
                        self.add_mark(j, m.id(), add, 10, sec);
                    }
                }
            }
            PrimitiveEffect::DashBlink {
                range,
                duration,
                instant_blink,
                invuln_during,
                unstoppable_during,
                path_radius,
                path_damage,
                arrival_radius,
                arrival_damage,
                school,
                slow_pct,
                slow_seconds,
                stun_seconds,
                knockback_dist,
                backward_hop,
                applies_mark,
            } => {
                let r = self.effect_measure(ability_id, rank, range, 1.0);
                let raw_goal = self.resolve_target_pos(target, r);
                let afterburn =
                    self.caster_type() == EntityTemplate::Glaive.as_raw() && slot == AbilitySlot::A;
                let rose = self.caster_type() == EntityTemplate::Blackfeather.as_raw()
                    && slot == AbilitySlot::C;
                let tracked = if slot == AbilitySlot::C {
                    match EntityTemplate::from_raw(self.caster_type()) {
                        Some(EntityTemplate::Blackfeather) => {
                            Some(crate::DashProjectile::RoseOffensive)
                        }
                        Some(EntityTemplate::Inara) => Some(crate::DashProjectile::InaraRush),
                        _ => None,
                    }
                } else {
                    None
                };
                let goal = if let Some(kind) = tracked {
                    let reach = if kind == crate::DashProjectile::InaraRush {
                        origin.dist(raw_goal).min(r)
                    } else {
                        r
                    };
                    self.room.dash_goal(origin, raw_goal, reach, kind)
                } else if afterburn {
                    // ARAL 02 #18686 and #27558 aim short of the endpoint.
                    let (dx, dy) = dir_between(origin, raw_goal);
                    Position {
                        x: origin.x + dx * r,
                        y: origin.y + dy * r,
                    }
                } else if backward_hop {
                    let (dx, dy) = dir_between(origin, raw_goal);
                    clamp_map_pos(Position {
                        x: origin.x - dx * r,
                        y: origin.y - dy * r,
                    })
                } else {
                    raw_goal
                };
                // Afterburn travels at the same speed advertised by its
                // forced move, even when terrain clips the dash.
                let afterburn_speed =
                    afterburn.then(|| self.var(ability_id, rank, "DashSpeed", [30.; 5]).max(0.01));
                let dur = afterburn_speed.map_or_else(
                    || self.eval_var(ability_id, rank, duration),
                    |speed| r / speed,
                );
                if self.room.bulwark_blocks_leap(self.caster, goal) {
                    return;
                }
                if instant_blink || dur <= 0.05 {
                    self.move_self_forced(goal, crate::ForcedMoveKind::Blink, 80.0, 0.0);
                    let arr_dmg = self.eval_var(ability_id, rank, arrival_damage) * dmg_mult;
                    let stun = self.eval_var(ability_id, rank, stun_seconds);
                    let slow_p = self.eval_var(ability_id, rank, slow_pct);
                    let slow_s = self.eval_var(ability_id, rank, slow_seconds);
                    if arr_dmg > 0.0 || stun > 0.0 || knockback_dist > 0.0 {
                        let center = self.caster_pos();
                        for j in self.enemies_in_radius(center, arrival_radius.max(1.5), false) {
                            if arr_dmg > 0.0 {
                                self.deal_damage(j, arr_dmg, school.school(), 0.0, false);
                            }
                            if stun > 0.0 {
                                self.apply_stun(j, stun);
                            }
                            if slow_p > 0.0 && slow_s > 0.0 {
                                self.apply_slow(j, slow_p, slow_s);
                            }
                            if knockback_dist > 0.0 {
                                self.knockback(j, center, knockback_dist, 0.0);
                            }
                            if let Some((m, add, sec)) = applies_mark {
                                self.add_mark(j, m.id(), add, 10, sec);
                            }
                        }
                    }
                } else {
                    // Only the ARAL leaps cross terrain. Every other dash ends at
                    // the first obstacle, so announce that point and keep the pace.
                    let reach = origin.dist(goal);
                    let goal = if tracked.is_some() && self.room.is_aral_lane() {
                        goal
                    } else {
                        self.clip_motion(origin, goal)
                    };
                    let dur = if reach > 0. {
                        dur * origin.dist(goal) / reach
                    } else {
                        dur
                    };
                    let dur_ticks = if afterburn {
                        (dur * TICK_HZ as f32).ceil() as u64
                    } else {
                        seconds_to_ticks(dur).max(1)
                    };
                    let end_tick = self.tick + dur_ticks;
                    let dist = origin.dist(goal);
                    let dur_sec = dur_ticks as f32 / TICK_HZ as f32;
                    let speed = if let Some(speed) = afterburn_speed {
                        self.kit_or_insert().forced_move_lock_until = end_tick;
                        speed
                    } else if tracked.is_some() {
                        let height = self
                            .room
                            .dash_height(goal)
                            .or_else(|| self.room.ground_height(origin))
                            .unwrap_or_default();
                        dist.hypot(height) / dur_sec
                    } else {
                        (dist / dur_sec.max(0.05)).max(1.0)
                    };
                    if dist > 0.01 {
                        // A bot can otherwise start Feint of Heart halfway
                        // through Rose Offensive. The remaining DashMotion
                        // steps would overwrite the newly announced lunge.
                        if rose {
                            let defence = self.var(
                                ability_id,
                                rank,
                                "BonusDefenseDuringDash",
                                [75., 125., 175., 175., 175.],
                            );
                            // The resource falls off one 100ms update after landing.
                            let protection = dur_sec + 0.1;
                            self.grant_fortified(self.caster, defence, protection);
                            self.set_unstoppable(self.caster, protection);
                            let opponent = self.room.entities[self.caster].team ^ 1;
                            self.room.reveal_attacker_to_team(self.caster, opponent);
                        }
                        if rose && self.room.entities[self.caster].bot {
                            let kit = self.kit_or_insert();
                            kit.forced_move_lock_until = kit.forced_move_lock_until.max(end_tick);
                        }
                        self.emit_forced_move(
                            self.caster_id(),
                            crate::ForcedMoveKind::Dash,
                            origin,
                            goal,
                            speed,
                            0.0,
                            dur_sec,
                        );
                        if let Some(kind) = tracked {
                            self.attach_dash_projectile(kind, origin);
                        }
                    }
                    self.spawn_effect(
                        KitEffectKind::DashMotion {
                            ability_slot: slot.idx() as u8,
                            start: origin,
                            start_tick: self.tick,
                            end_tick,
                            invuln: invuln_during,
                            unstoppable: unstoppable_during,
                            path_radius: path_radius.max(1.2),
                            path_damage: self.eval_var(ability_id, rank, path_damage),
                            rose_crystal: (rose && self.room.is_aral_lane()).then(|| {
                                let mut inputs = self.eval_inputs();
                                inputs.wp = 0.;
                                inputs.bonus_wp = 0.;
                                self.eval_with_inputs(ability_id, rank, path_damage, inputs)
                            }),
                            arrival_radius: arrival_radius.max(1.5),
                            arrival_damage: self.eval_var(ability_id, rank, arrival_damage),
                            school: school.school(),
                            slow_pct: self.eval_var(ability_id, rank, slow_pct),
                            slow_ticks: seconds_to_ticks(self.eval_var(
                                ability_id,
                                rank,
                                slow_seconds,
                            )),
                            stun_ticks: seconds_to_ticks(self.eval_var(
                                ability_id,
                                rank,
                                stun_seconds,
                            )),
                            knockback_dist,
                            applies_mark: applies_mark
                                .map(|(m, add, sec)| (m.id(), add, seconds_to_ticks(sec))),
                            hit_actors: Vec::new(),
                            superseded: false,
                        },
                        origin,
                        goal,
                    );
                }
            }
            PrimitiveEffect::SelfBuff {
                stat,
                amount,
                duration,
                decaying,
                empowered_attacks,
                empowered_bonus_damage,
                empowered_stun_seconds,
                empowered_slow_pct,
                empowered_slow_seconds,
                empowered_knockback,
                resets_attack_cd,
            } => {
                if resets_attack_cd {
                    self.reset_attack_cd();
                }
                let amt = self.eval_var(ability_id, rank, amount);
                let dur = self.effect_measure(ability_id, rank, duration, 0.5);
                if amt != 0.0 {
                    if decaying {
                        self.add_decaying_buff(self.caster, stat, amt, dur);
                    } else {
                        self.add_buff(self.caster, stat, amt, dur);
                    }
                }
                if empowered_attacks > 0 {
                    let bonus = self.eval_var(ability_id, rank, empowered_bonus_damage) * dmg_mult;
                    self.empower_next_attacks(
                        empowered_attacks,
                        bonus,
                        false,
                        empowered_stun_seconds,
                        empowered_slow_pct,
                        empowered_slow_seconds,
                        empowered_knockback,
                        dur,
                    );
                }
            }
            PrimitiveEffect::AllyHealBarrier {
                radius,
                include_self,
                target_only,
                burst_heal,
                hot_per_sec,
                hot_duration,
                barrier,
                barrier_duration,
                fortified,
                fortified_duration,
                self_cast_mult,
                grants_attack_buff_stacks,
                grants_attack_bonus_dmg,
            } => {
                let rad = self.eval_var(ability_id, rank, radius);
                let center = self.resolve_target_pos(target, rad.max(10.0));
                let targets = if target_only {
                    self.resolve_target_idx(target)
                        .filter(|&j| self.room.entities[j].team == self.caster_team())
                        .into_iter()
                        .collect()
                } else {
                    self.allies_in_radius(center, rad.max(1.0), include_self, true)
                };
                let bh = self.eval_var(ability_id, rank, burst_heal) * heal_mult;
                let hot_sec = self.eval_var(ability_id, rank, hot_duration);
                let hot = self.eval_var(ability_id, rank, hot_per_sec) * hot_sec * heal_mult;
                let bar = self.eval_var(ability_id, rank, barrier) * barrier_mult;
                let bar_dur = self.eval_var(ability_id, rank, barrier_duration).max(1.0);
                let fort = self.eval_var(ability_id, rank, fortified);
                let fort_dur = self.effect_measure(ability_id, rank, fortified_duration, 1.0);
                let grant_bonus_dmg = if grants_attack_buff_stacks > 0 {
                    self.eval_var(ability_id, rank, grants_attack_bonus_dmg)
                } else {
                    0.0
                };
                for j in targets {
                    let sm = if j == self.caster && self_cast_mult > 0.0 {
                        self_cast_mult
                    } else {
                        1.0
                    };
                    if bh + hot > 0.0 {
                        self.heal_unit(j, (bh + hot) * sm);
                    }
                    if bar > 0.0 {
                        self.grant_barrier(j, bar * sm, bar_dur, None);
                    }
                    if fort > 0.0 {
                        self.grant_fortified(j, fort * sm, fort_dur);
                    }
                    if grants_attack_buff_stacks > 0 {
                        let until = self.tick + seconds_to_ticks(bar_dur);
                        let k = self.kit_or_insert_at(j);
                        k.empowered_attacks = grants_attack_buff_stacks;
                        k.empowered_until = until;
                        k.empowered_bonus_damage = grant_bonus_dmg;
                        k.empowered_is_crystal = true;
                    }
                }
            }
            PrimitiveEffect::ChannelBeam {
                duration,
                ticks_per_sec,
                range,
                width,
                dps,
                school,
                lock_caster,
                slow_pct,
                stun_target,
                global_all_heroes,
                shield_pierce,
                structure_damage,
                minion_mult,
            } => {
                let dur = self.effect_measure(ability_id, rank, duration, 0.2);
                let structure_mult = match structure_damage {
                    super::BeamStructureDamage::Multiplier(scale) => scale,
                    super::BeamStructureDamage::Reduction(reduction) => {
                        1. - self.eval_var(ability_id, rank, reduction)
                    }
                };
                let r = self.effect_measure(ability_id, rank, range, 1.0);
                let aim = self.resolve_target_pos(target, r);
                let target_id = if let CastTarget::Entity(id) = target {
                    if stun_target { id } else { 0 }
                } else {
                    0
                };
                let ticks_per_sec = self.eval_var(ability_id, rank, ticks_per_sec);
                let pulses = (dur * ticks_per_sec).round() as u64;
                if lock_caster {
                    self.room
                        .entities
                        .set_order(self.caster, crate::Command::Stop);
                }
                self.spawn_effect(
                    KitEffectKind::ChannelBeam {
                        ability_slot: slot.idx() as u8,
                        target_id,
                        cadence: super::ChannelCadence::new(self.tick, pulses),
                        end_tick: self.tick + seconds_to_ticks(dur),
                        range: r,
                        width,
                        tick_damage: self.eval_var(ability_id, rank, dps),
                        tick_heal: 0.0,
                        school: school.school(),
                        lock_caster,
                        slow_pct: self.eval_var(ability_id, rank, slow_pct),
                        stun_target,
                        global_all_heroes,
                        shield_pierce: self.eval_var(ability_id, rank, shield_pierce),
                        structure_mult,
                        minion_mult,
                    },
                    origin,
                    aim,
                );
            }
            PrimitiveEffect::SummonPet(spec) => spec.spawn(self, ability_id, rank, target),
            PrimitiveEffect::TrapZone {
                arm_delay,
                duration,
                trigger_radius,
                blast_radius,
                damage,
                school,
                root_seconds,
                stun_seconds,
                slow_pct,
                max_traps,
                reveals_enemies,
            } => {
                // Shattered Fang's automatic mines do not consume the
                // manually placed Binding Mine's capacity.
                let aral = self.room.is_aral_lane();
                let mut existing = self.owned_effect_handles(|eff| {
                    matches!(eff.kind, KitEffectKind::TrapZone { .. })
                        && !(aral
                            && eff.child.is_some_and(|c| {
                                c.template
                                    == halcyon_data::CombatChildTemplate::YlvaShatteredFangTrap
                            }))
                });
                while existing.len() >= usize::from(max_traps.max(1)) {
                    let oldest = existing.remove(0);
                    self.room.entities.remove_spell_handle::<KitEffect>(oldest);
                }
                let center = self.resolve_target_pos(target, 12.0);
                let arm = self.eval_var(ability_id, rank, arm_delay);
                let dur = self.effect_measure(ability_id, rank, duration, 2.0);
                self.spawn_effect(
                    KitEffectKind::TrapZone {
                        ability_slot: slot.idx() as u8,
                        armed_at: self.tick + seconds_to_ticks(arm),
                        end_tick: self.tick + seconds_to_ticks(dur),
                        trigger_radius: self.effect_measure(ability_id, rank, trigger_radius, 0.8),
                        blast_radius: self.effect_measure(ability_id, rank, blast_radius, 1.5),
                        damage: self.eval_var(ability_id, rank, damage),
                        school: school.school(),
                        root_ticks: seconds_to_ticks(self.eval_var(ability_id, rank, root_seconds)),
                        stun_ticks: seconds_to_ticks(self.eval_var(ability_id, rank, stun_seconds)),
                        slow_pct: self.eval_var(ability_id, rank, slow_pct),
                        reveals: reveals_enemies,
                        detonate_on_caster_damage: false,
                    },
                    center,
                    center,
                );
            }
            PrimitiveEffect::SegmentBarrier {
                radius_or_span,
                duration,
                arm_delay,
                dps_or_hit_damage,
                school,
                stun_seconds,
                silence_seconds,
                slow_pct,
                max_stakes: _,
                is_ring_arena,
            } => {
                // Silvernail has already resolved the span and lifetime,
                // including the talent multiplier, before linking stakes.
                let rad = self.eval_var(ability_id, rank, radius_or_span);
                let dur = self.eval_var(ability_id, rank, duration);
                let arm = self.eval_var(ability_id, rank, arm_delay);
                // The caster supplied the same in-range point used for link selection.
                let center = self.resolve_target_pos(target, 0.);
                let (end_pos, anchor) = if is_ring_arena {
                    (center, center)
                } else {
                    // Connect to previous recent stake if within span, otherwise form perpendicular barrier segment.
                    let owner_id = self.caster_id();
                    let prev_stake = self
                        .room
                        .entities
                        .spells::<KitEffect>()
                        .filter_map(|eff| {
                            (eff.owner_id == owner_id
                                && matches!(
                                    eff.kind,
                                    KitEffectKind::SegmentBarrier {
                                        is_ring_arena: false,
                                        ..
                                    }
                                )
                                && eff.position.dist(center) <= rad * 2.0)
                                .then_some(eff.position)
                        })
                        .last();
                    let other = prev_stake.unwrap_or(Position {
                        x: center.x,
                        y: center.y + 0.1,
                    });
                    (other, center)
                };
                self.spawn_effect(
                    KitEffectKind::SegmentBarrier {
                        ability_slot: slot.idx() as u8,
                        armed_at: self.tick + seconds_to_ticks(arm),
                        end_tick: self.tick + seconds_to_ticks(dur),
                        end_pos,
                        radius: rad,
                        is_ring_arena,
                        dps_or_hit_damage: self.eval_var(ability_id, rank, dps_or_hit_damage),
                        school: school.school(),
                        stun_ticks: seconds_to_ticks(self.eval_var(ability_id, rank, stun_seconds)),
                        silence_ticks: seconds_to_ticks(self.eval_var(
                            ability_id,
                            rank,
                            silence_seconds,
                        )),
                        slow_pct: self.eval_var(ability_id, rank, slow_pct),
                        next_tick: self.tick,
                        struck_recently: Vec::new(),
                    },
                    anchor,
                    end_pos,
                );
            }
            PrimitiveEffect::StealthMode {
                pre_delay: _,
                duration,
                speed_bonus,
                affect_allies,
                break_on_damage: _,
                break_on_attack: _,
                re_stealth_delay: _,
            } => {
                let dur = self.effect_measure(ability_id, rank, duration, 1.0);
                let spd = self.eval_var(ability_id, rank, speed_bonus);
                if affect_allies {
                    let allies = self.allies_in_radius(origin, MOONCLOAK_RADIUS, true, true);
                    for a in allies {
                        self.set_stealth(a, crate::StealthKind::FlickerUltimate, dur, spd, 0.7);
                    }
                } else {
                    self.set_stealth(
                        self.caster,
                        crate::StealthKind::FlickerUltimate,
                        dur,
                        spd,
                        0.7,
                    );
                }
            }
            PrimitiveEffect::MarkStacks {
                mark,
                on_self,
                add_stacks,
                max_stacks,
                duration,
                consume_all,
                damage_per_stack,
                heal_per_stack,
                school,
                mortal_wound_seconds,
            } => {
                let idx = if on_self {
                    Some(self.caster)
                } else {
                    self.resolve_target_idx(target)
                };
                if let Some(j) = idx {
                    if add_stacks > 0 {
                        self.add_mark(j, mark.id(), add_stacks as u8, max_stacks, duration);
                    }
                    if mortal_wound_seconds > 0.0 {
                        self.apply_mortal_wound(j, mortal_wound_seconds);
                    }
                    if consume_all {
                        let stacks = self.consume_mark(j, mark.id());
                        if stacks > 0 {
                            let d = self.eval_var(ability_id, rank, damage_per_stack)
                                * f32::from(stacks)
                                * dmg_mult;
                            if d > 0.0 {
                                self.deal_damage(j, d, school.school(), 0.0, false);
                            }
                            let h = self.eval_var(ability_id, rank, heal_per_stack)
                                * f32::from(stacks)
                                * heal_mult;
                            if h > 0.0 {
                                self.heal_unit(self.caster, h);
                            }
                        }
                    }
                }
            }
            PrimitiveEffect::ExecuteDamage {
                threshold_instant_kill_pct,
                missing_hp_pct,
                school,
                nonhero_cap,
            } => {
                if let Some(tj) = self.resolve_target_idx(target) {
                    let thr = self.eval_var(ability_id, rank, threshold_instant_kill_pct);
                    let tv = self.room.entities.vitals(tj);
                    let target_kind = self.room.entities[tj].kind;
                    if thr > 0.0 && tv.max_hp > 0.0 && (tv.hp / tv.max_hp) <= thr {
                        let kill_dmg = tv.hp + 9999.0;
                        self.deal_damage(tj, kill_dmg, DamageSchool::True, 1.0, false);
                    } else {
                        let pct = self.eval_var(ability_id, rank, missing_hp_pct);
                        if pct > 0.0 {
                            let missing = (tv.max_hp - tv.hp).max(0.0);
                            let mut dmg = missing * pct * dmg_mult;
                            if target_kind != Kind::Hero && nonhero_cap > 0.0 {
                                dmg = dmg.min(nonhero_cap);
                            }
                            self.deal_damage(tj, dmg, school.school(), 0.0, false);
                        }
                    }
                }
            }
            PrimitiveEffect::CleanseImmune {
                cleanse_cc,
                cc_immune_seconds,
                untargetable_seconds,
            } => {
                if cleanse_cc {
                    self.cleanse_cc(self.caster);
                }
                let imm = self.eval_var(ability_id, rank, cc_immune_seconds);
                if imm > 0.0 {
                    self.set_unstoppable(self.caster, imm);
                }
                let untarg = self.eval_var(ability_id, rank, untargetable_seconds);
                if untarg > 0.0 {
                    self.set_untargetable(self.caster, untarg);
                }
            }
            PrimitiveEffect::FormSwap {
                to_form,
                empowers_next_attack,
                bonus_damage,
                slow_pct,
                slow_seconds,
            } => {
                self.swap_form(to_form);
                if empowers_next_attack {
                    let bonus = self.eval_var(ability_id, rank, bonus_damage) * dmg_mult;
                    self.empower_next_attacks(
                        1,
                        bonus,
                        true,
                        0.0,
                        slow_pct,
                        slow_seconds,
                        0.0,
                        4.0,
                    );
                }
            }
            PrimitiveEffect::AmmoPool {
                slot: pool_slot,
                max_charges,
                reload_seconds: _,
                grant_charges,
                grant_resource,
            } => {
                let max_c = self
                    .eval_var(ability_id, rank, max_charges)
                    .round()
                    .max(1.0) as u8;
                let s_idx = pool_slot.base_slot().idx();
                if grant_charges != 0 {
                    let cur = self
                        .room
                        .kit_ammo_charges(self.caster, pool_slot.base_slot());
                    let next = (i16::from(cur) + i16::from(grant_charges))
                        .clamp(0, i16::from(max_c)) as u8;
                    let k = self.kit_or_insert();
                    k.charges[s_idx] = next;
                    k.charges_initialized[s_idx] = true;
                }
                if grant_resource != 0.0 {
                    self.add_resource(grant_resource);
                }
            }
            PrimitiveEffect::RefreshCooldown {
                slot: target_slot,
                reduce_pct,
                reduce_flat_sec,
                overdrive_only,
            } => {
                if !overdrive_only || rank >= 5 {
                    let s = target_slot.base_slot();
                    if reduce_pct >= 1.0 {
                        self.reset_slot_cd(s);
                    } else {
                        if reduce_pct > 0.0 {
                            let rem = self.room.entities.cooldown(self.caster)[s.idx()]
                                .saturating_sub(self.tick)
                                as f32
                                / TICK_HZ as f32;
                            self.reduce_slot_cd(s, rem * reduce_pct);
                        }
                        if reduce_flat_sec > 0.0 {
                            self.reduce_slot_cd(s, reduce_flat_sec);
                        }
                    }
                }
            }
            PrimitiveEffect::OpenRecast {
                slot: recast_slot,
                window_seconds,
                stage,
            } => {
                let target_id = match target {
                    CastTarget::Entity(id) => id,
                    CastTarget::SelfCast | CastTarget::Point(_) => 0,
                };
                let win = self.eval_var(ability_id, rank, window_seconds).max(1.0);
                self.open_recast(recast_slot.base_slot(), stage, target_id, win);
            }
        }
    }
}
