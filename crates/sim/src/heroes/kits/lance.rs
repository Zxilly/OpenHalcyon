//! ARAL Gythian Wall. The active shield keeps its cast direction, whereas
//! the basic-attack stance follows the target for up to 4.4 seconds.
use super::{strike_damage::Base, unit_dir};
use crate::ecs::progression::{Components, PendingDefeats};
use crate::heroes::engine::{BuffStatKind, HeroKitContext, KitEffectKind, ValueSpec};
use crate::{DamageSchool, Event, HeroAbilityEvent, ImpactEffect, Kind, Position, Room, TICK_HZ};

pub(super) const WALL_REACH: f32 = 4.5;

const GUARD_X: usize = 0;
const GUARD_Y: usize = 1;

#[cfg(test)]
mod tests;

pub(super) fn raise_guard(ctx: &mut HeroKitContext<'_, '_>, dx: f32, dy: f32, duration: f32) {
    let k = ctx.kit_or_insert();
    k.values[GUARD_X] = dx;
    k.values[GUARD_Y] = dy;
    k.lock_target_id = 0;
    k.lock_target_until = 0;
    // This state also controls stamina. Keep the generic omnidirectional
    // damage-reduction stat neutral and evaluate the facing on each hit.
    ctx.add_buff(ctx.caster, BuffStatKind::LanceGuard, 0., duration);
    // 00 #11042..52, 02 #9313..15. The guard precedes the first
    // contact even without Reinforced Walls or an HP impact.
    let source = ctx.caster_id();
    let kind = crate::SimBuffKind::LanceGuard;
    ctx.room.emit_sim_buff_applied(
        crate::ActiveSimBuff {
            instance: crate::ecs::world::sim_buff_instance(source, kind),
            source,
            target: source,
            kind,
            remaining_seconds: duration,
            stacks: 1,
        },
        ctx.events,
    );
}

pub(super) const WALL_DAMAGE: [f32; 5] = [80., 115., 150., 185., 220.];

pub(super) struct Wall {
    pub(super) stun: f32,
    pub(super) distance: f32,
    pub(super) speed: f32,
}

impl Wall {
    pub(super) fn sweep(
        &self,
        ctx: &mut HeroKitContext<'_, '_>,
        rank: u8,
        scale: f32,
        (dx, dy): (f32, f32),
    ) {
        let origin = ctx.caster_pos();
        // WBASE, CR, BWR. 02 #11360 has 115 + 0.6 x 55, with no base
        // attack power. 00 #93954..55 splits 0.8 x 54.54545 from 220.
        let damage = Base::Weapon.sample(
            ctx,
            "Ability__Lance__B",
            rank,
            ValueSpec::var_scaled("Damage", WALL_DAMAGE, 0.8, 0., 0.6, 0.),
        );
        let targets: Vec<_> = {
            // ARAL 02 #9309..9328 hits Amael 4.43 away from the aim point.
            // Use the forward sweep at Lance, allowing a body to overlap its
            // edge. ARAL 00 #9302..9304 and #93966 include opposing towers.
            ctx.room
                .entities
                .iter()
                .enumerate()
                .filter_map(|(i, e)| {
                    if e.team == ctx.caster_team()
                        || ctx.room.entities.hp(i) <= 0.
                        || !matches!(
                            e.kind,
                            Kind::Hero | Kind::Minion | Kind::Neutral | Kind::Tower
                        )
                    {
                        return None;
                    }
                    let p = ctx.room.entities.position(i);
                    let radius = crate::ecs::world::basic_attack_collision_radius(e);
                    (p.dist(origin) <= WALL_REACH + radius
                        && (p.x - origin.x) * dx + (p.y - origin.y) * dy >= -radius)
                        .then_some(i)
                })
                .collect()
        };
        let mut pending = PendingDefeats::default();
        ctx.committed_group(
            &mut pending,
            &targets,
            Components::CrystalThenWeapon,
            |_, _| ImpactEffect::LanceWall,
            |ctx, j, effect| {
                for (school, raw) in [
                    (DamageSchool::Crystal, damage.crystal),
                    (DamageSchool::Weapon, damage.weapon),
                ] {
                    ctx.deal_scaled_damage_with_effect(j, (raw, scale), school, 0., false, effect);
                }
                self.push(ctx, j, dx, dy);
            },
            |_| {},
        );
        pending.finish(ctx.room, ctx.events);
    }

    fn push(&self, ctx: &mut HeroKitContext<'_, '_>, j: usize, dx: f32, dy: f32) {
        let Self {
            distance,
            speed,
            stun: wall_stun,
        } = *self;
        let target = ctx.room.entities[j].id;
        let start = ctx.room.entities.position(j);
        // Targets travel parallel to the cast, even at the edge of the sweep.
        let from = Position {
            x: start.x - dx * distance,
            y: start.y - dy * distance,
        };
        // #71576..86. The shield blocks both components and the push.
        // The final 749 still applies without a separate control attempt.
        let wall = ctx.room.entities[j].kind != Kind::Tower
            && ctx.can_finish_contact(j)
            && !ctx.target_blocks_debuffs(j)
            && !ctx
                .room
                .entities
                .status(j)
                .blocks_movement_impairment(ctx.tick)
            && ctx.knockback_with_speed(j, from, distance, 0., Some(speed));
        let end = ctx.room.entities.position(j);
        let travel = start.dist(end);
        let push_seconds = (wall || travel > 0.).then_some(travel / speed);
        if wall && travel == 0. {
            // ARAL 00 #84255..84259: an actor already against terrain
            // still receives 34, 750 and an in-place 0403.
            ctx.emit_forced_move(
                target,
                crate::ForcedMoveKind::Knockback,
                start,
                end,
                speed,
                0.,
                0.,
            );
        }
        ctx.events.push(
            crate::HeroAbilityEvent::LanceWallContact {
                source: ctx.caster_id(),
                target,
                push_seconds,
                wall,
            }
            .into(),
        );
        if wall {
            // ARAL 02 #9324..9391. 750 carries the full 0.265 s flight;
            // the stun starts in its final 100 ms movement interval.
            let delay = ((travel / speed) * 10.).floor() as u64 * (TICK_HZ / 10);
            if delay == 0 {
                ctx.apply_precise_stun(j, wall_stun);
            } else {
                ctx.spawn_effect(
                    KitEffectKind::LanceWallStun {
                        victim: target,
                        impact: ctx.tick + delay,
                        stun_seconds: wall_stun,
                    },
                    start,
                    end,
                );
            }
        }
    }
}

impl Room<'_> {
    fn lance_lock_value(&self, i: usize, spec: ValueSpec) -> f32 {
        spec.resolve(
            self.abilities.hero_kits.as_ref(),
            self.entities[i].type_id,
            "Ability__Lance__B",
            self.entities.ability_ranks(i)[1].max(1),
            Default::default(),
        )
    }
    pub(crate) fn lance_lock_ticks(&self, i: usize) -> u64 {
        crate::heroes::engine::seconds_to_ticks(
            self.lance_lock_value(i, ValueSpec::var("Passive Lock On Duration", [4.4; 5])),
        )
    }
    fn lance_lock_range(&self, i: usize) -> f32 {
        self.lance_lock_value(i, ValueSpec::var("Passive Lock On Max Distance", [7.; 5]))
    }

    pub(crate) fn clear_lance_lock(&mut self, index: usize) {
        if let Some(k) = self.entities.hero_kit_mut(index) {
            k.lock_target_id = 0;
            k.lock_target_until = 0;
        }
    }

    pub(crate) fn update_lance_lock(&mut self, i: usize, events: &mut Vec<Event>) {
        let Some(k) = self.entities.hero_kit(i) else {
            return;
        };
        if k.lock_target_id == 0 {
            return;
        }
        if self.tick >= k.lock_target_until {
            self.clear_lance_lock(i);
        } else if self.index(k.lock_target_id).is_none_or(|target| {
            self.entities.hp(target) <= 0.
                || self
                    .entities
                    .position(i)
                    .dist(self.entities.position(target))
                    > self.lance_lock_range(i)
        }) {
            self.clear_lance_lock(i);
            events.push(
                HeroAbilityEvent::LanceStrafeLost {
                    source: self.entities[i].id,
                }
                .into(),
            );
        }
    }

    pub(crate) fn lance_guard_multiplier(
        &mut self,
        lance: usize,
        attacker: u32,
        events: &mut Vec<Event>,
    ) -> f32 {
        let Some(k) = self.entities.hero_kit(lance) else {
            return 1.;
        };
        let Some(src) = self.index(attacker) else {
            return 1.;
        };
        let origin = self.entities.position(lance);
        let enemy = self.entities.position(src);
        if src == lance || origin == enemy {
            return 1.;
        }
        let active = k
            .buffs
            .iter()
            .any(|b| b.stat == BuffStatKind::LanceGuard && b.until > self.tick);
        let facing = if active {
            (k.values[GUARD_X], k.values[GUARD_Y])
        } else if self.tick < k.lock_target_until
            && let Some(i) = self.index(k.lock_target_id)
            && self.entities.hp(i) > 0.
            && self.entities.position(i).dist(origin) <= self.lance_lock_range(lance)
        {
            unit_dir(origin, self.entities.position(i))
        } else {
            return 1.;
        };
        let (dx, dy) = unit_dir(origin, enemy);
        let turret = self.entities[src].kind == Kind::Tower;
        let source = self.entities[lance].id;
        let rank = self.entities.ability_ranks(lance)[1].max(1);
        let ctx = HeroKitContext::new(self, events, lance);
        let v = ctx.vars("Ability__Lance__B", rank);
        // The guard includes both edges of the arc. Evaluate the cosine
        // in f64 so the native 120 degree arc keeps its exact 0.5 threshold.
        let arc = v.var("Guard Arc Degrees", [120.; 5]);
        if dx * facing.0 + dy * facing.1 < (f64::from(arc).to_radians() * 0.5).cos() as f32 {
            return 1.;
        }
        let reduction = if active {
            v.var_cp("Active Damage Reduction", [0.6; 5], 0.0015)
                .min(v.var("Active Damage Reduction Cap", [0.9; 5]))
        } else {
            v.var_cp("Passive Damage Reduction", [0.2; 5], 0.0012)
                .min(v.var("Passive Damage Reduction Cap", [0.5; 5]))
        };
        let factor = if turret {
            v.var("Turret Mitigation", [0.5; 5])
        } else {
            1.
        };
        // The first extended operand of 743 is the incoming direction,
        // not the facing. 62 stationary origins agree within 0.0001 rad.
        events.push(
            HeroAbilityEvent::LanceGuardImpact {
                source,
                attacker,
                angle: (origin.y - enemy.y).atan2(origin.x - enemy.x),
            }
            .into(),
        );
        1. - reduction * factor
    }
}
