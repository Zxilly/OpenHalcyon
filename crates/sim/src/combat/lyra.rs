//! Principle Arcanum. A pending second missile belongs to the original
//! attack order. Once launched, each missile has its own homing lifetime.
use super::*;
use crate::heroes::{engine::HeroKitContext, talents::TalentSpecial};
use crate::{LyraHeavyRelease, ProjectileId};

// Lyra v7 ActorDef +584 and Lyra_HeavyAttack +51816, both with 1.0 WP.
// ARAL ff8a37e1 records 7945/8009: L4, CP39 vs 29.546 shield.
pub(super) const LIGHT: LevelScaledDamage = LevelScaledDamage {
    base_damage: 60.,
    damage_per_level: 3.181,
    crystal_ratio: 0.4,
};
const HEAVY: LevelScaledDamage = LevelScaledDamage {
    base_damage: 70.,
    damage_per_level: 10.,
    crystal_ratio: 1.2,
};
const HEAVY_COOLDOWN: f32 = 1.2;
const HEAVY_SLOW_PER_BONUS_HP: f32 = 0.0005;
const HEAVY_SLOW_SECONDS: f32 = 1.;

#[derive(Debug, Clone, Copy, Serialize)]
pub(super) struct Windup {
    pub(super) light: Option<ProjectileId>,
    pub(super) target: u32,
    origin: Position,
    heavy_due: u64,
    bonus_crystal: f32,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub(super) enum Missile {
    Light { bonus_crystal: f32 },
    Heavy,
}

// In ff8a37e1 all 72 pairs cross 1/0/0 resource updates to the first
// muzzle and 9/6/5 from play to the second, at AS 1.099..1.198,
// 1.631..1.697 and 1.73..1.763. Interpolate other speeds at the
// resolution of the 10 Hz witness. The 0428 value stays unquantized.
fn delay(seconds: f32, speed: f32) -> u64 {
    ((seconds * 10. / speed) as u64).saturating_sub(1) * (TICK_HZ / 10)
}

impl Room<'_> {
    fn lyra_speed(&self, actor: usize) -> f32 {
        let hero = &self.entities[actor];
        let base = hero
            .base_attack_speed(self.entities.level(actor))
            .unwrap_or(1.);
        let haste = hero.item_stats.attack_speed + self.kit_bonus_stats(actor).attack_speed;
        let atlas = crate::items::actives::atlas_attack_speed_multiplier(
            self.entities.item_runtime(actor),
            self.tick,
        );
        (base + haste).max(1.) * atlas.max(0.05)
    }

    pub(crate) fn lyra_channeling(&self, actor: u32, target: u32) -> bool {
        self.entities
            .spells::<SpellEffect>()
            .any(|s| s.src == actor && matches!(s.area, Area::LyraWindup(w) if w.target == target))
    }

    pub(crate) fn start_lyra_attack(
        &mut self,
        actor: usize,
        mut attack: SpellEffect,
        light: ProjectileId,
        bonus_crystal: f32,
        events: &mut Vec<Event>,
    ) {
        let Area::BasicTarget(target, _) = attack.area else {
            unreachable!()
        };
        let speed = self.lyra_speed(actor);
        let windup = Windup {
            light: Some(light),
            target,
            origin: self.entities.position(actor),
            heavy_due: self.tick + delay(HEAVY_COOLDOWN, speed).max(1),
            bonus_crystal,
        };
        attack.area = Area::LyraWindup(windup);
        attack.due = self.tick + delay(0.3, speed);
        if attack.due > self.tick || attack.advance_lyra(windup, self, events) {
            self.entities.spawn_spell(attack);
        }
    }

    fn lyra_heavy_damage(&self, source: usize, target: usize) -> f32 {
        let hero = &self.entities[source];
        let victim = &self.entities[target];
        let atk = self.kit_bonus_stats(source);
        let def = self.kit_bonus_stats(target);
        let cp = hero.item_stats.crystal * (1. + atk.crystal_pct) + atk.crystal_flat;
        let wp = (hero.stats.weapon + atk.weapon_flat) * (1. + atk.weapon_pct);
        let raw = (HEAVY.at(self.entities.level(source), cp) + wp)
            * self.hero_5v5_crystal_multiplier(hero.id, victim.kind)
            * (1. + atk.damage_amp);
        crate::items::shop::mitigated(
            raw,
            (victim.stats.shield + def.shield_flat) * (1. + def.shield_pct),
            hero.item_stats.shield_pierce + atk.shield_pierce,
        )
    }
}

impl SpellEffect {
    pub(super) fn advance_lyra(
        &mut self,
        mut windup: Windup,
        world: &mut Room<'_>,
        events: &mut Vec<Event>,
    ) -> bool {
        let target = windup.target;
        if self.basic_windup_interrupted(world, target, true) {
            self.cancel_windup(events);
            return false;
        }
        let source = world.index(self.src).expect("live attacker");
        if world.entities.position(source) != windup.origin {
            self.cancel_windup(events);
            return false;
        }
        if self.due > world.tick {
            return true;
        }

        let mut impact = *self;
        let (projectile, missile, heavy) = if let Some(light) = windup.light.take() {
            self.area = Area::LyraWindup(windup);
            self.due = windup.heavy_due;
            (
                light,
                Missile::Light {
                    bonus_crystal: windup.bonus_crystal,
                },
                None,
            )
        } else {
            let victim = world.index(target).expect("live victim");
            let level = world.entities.level(source);
            let energy = world.entities.energy(source);
            let cost = 15. + 0.45 * f32::from(level.saturating_sub(1));
            let energy_spent = energy.max(0.).min(cost);
            let cooldown_seconds = HEAVY_COOLDOWN / world.lyra_speed(source);
            // No minimum energy. Interruptions before this point cost nothing.
            world
                .entities
                .set_energy(source, (energy - energy_spent).max(0.));
            world.entities.combat_clock_mut(source).next_attack =
                world.tick + (cooldown_seconds * TICK_HZ as f32).ceil() as u64;
            impact.critical = false;
            impact.damage = world.lyra_heavy_damage(source, victim);
            (
                world.next_hero_projectile(),
                Missile::Heavy,
                Some(LyraHeavyRelease {
                    energy_before: energy,
                    energy_spent,
                    cooldown_seconds,
                }),
            )
        };
        events.push(
            CombatEvent::LyraProjectile {
                source: self.src,
                target,
                projectile,
                heavy,
            }
            .into(),
        );

        // Estimated center-to-center speeds. Stationary targets 5–6 units
        // away take 3–5 and 2–3 resource updates respectively (11802..11994).
        let speed = if heavy.is_some() { 25. } else { 15. };
        impact.area = Area::LyraImpact(target, missile);
        impact.due = world.tick + 1;
        impact.basic_projectile_release_tick = Some(world.tick);
        impact.projectile = Some(TargetedProjectile {
            id: projectile,
            target,
            npc_source_kind: None,
            flight: Flight::Homing {
                position: windup.origin,
                step: speed / TICK_HZ as f32,
                charge: None,
            },
        });
        world.entities.spawn_spell(impact);
        heavy.is_none()
    }

    pub(super) fn finish_lyra(
        self,
        world: &mut Room<'_>,
        target: usize,
        missile: Missile,
        events: &mut Vec<Event>,
    ) {
        if let Missile::Light { bonus_crystal } = missile
            && bonus_crystal > 0.
        {
            world.hurt_item(
                self.src,
                self.team,
                target,
                bonus_crystal,
                DamageSchool::Crystal,
                events,
            );
        }
        let Some(source) = world.index(self.src) else {
            return;
        };
        if world.entities.hp(target) <= 0. {
            return;
        }
        let mut ctx = HeroKitContext::new(world, events, source);
        if ctx.talent_special() == TalentSpecial::LyraTwinMissilesNoSlow {
            // Retain the existing Twin Missiles bonus on its parent missile.
            // No independent tracked fire is established for the talent.
            let inputs = ctx.eval_inputs();
            let level = f32::from(ctx.room.entities.level(source));
            let bonus = match missile {
                Missile::Light { .. } => 12. + level * 3. + inputs.cp * 0.3,
                Missile::Heavy => 22. + level * 5. + inputs.cp * 0.55,
            };
            let scale = ctx.talent_mod("DAMAGE_MODIFIER").unwrap_or(0.65);
            let raw = (bonus + inputs.wp * 0.35) * (1. + scale);
            ctx.deal_damage(target, raw, DamageSchool::Crystal, 0., false);
        } else if matches!(missile, Missile::Heavy)
            && !ctx.target_blocks_debuffs(target)
            && !ctx
                .room
                .entities
                .status(target)
                .blocks_movement_impairment(ctx.tick)
        {
            // 701 is present even before the first bonus-health purchase.
            // Its base strength is zero. Only bonus HP changes move speed.
            let slow = ctx.room.entities.bonus_hp(source) * HEAVY_SLOW_PER_BONUS_HP;
            ctx.apply_slow(target, slow, HEAVY_SLOW_SECONDS);
            let target = ctx.room.entities[target].id;
            events.push(
                HeroAbilityEvent::LyraHeavySlow {
                    source: self.src,
                    target,
                    movement_instance: (slow > 0.).then(|| {
                        crate::ecs::world::sim_buff_instance(target, crate::SimBuffKind::Slow)
                    }),
                    seconds: HEAVY_SLOW_SECONDS,
                }
                .into(),
            );
        }
    }
}

#[cfg(test)]
mod tests;
