//! Damage modifiers and barrier consumption. This phase records both sides
//! of the shield transition before any post-hit grant can change them.
use super::{Contact, ImpactSpan, Receipt};
use crate::{DamagePresentation, DamageSchool, ImpactEffect, Kind, Room};
use halcyon_data::EntityTemplate;

pub(super) struct Mitigation {
    contact: Contact,
    presentation: DamagePresentation,
    source_bonus_weapon: f32,
    turret_shot: bool,
    outer_tower: bool,
}

impl Mitigation {
    pub(super) fn receipt(self, room: &Room<'_>) -> Receipt {
        let index = self.contact.target_idx;
        let victim = &room.entities[index];
        let hp = room.entities.hp(index);
        let hp_loss = self.presentation.unclamped_hp_damage.min(hp);
        Receipt {
            contact: self.contact,
            projectile: room.impact_projectile,
            target: victim.id,
            kind: victim.kind,
            victim_team: victim.team,
            presentation: self.presentation,
            hp_loss,
            hp_after: hp - hp_loss,
            source_bonus_weapon: self.source_bonus_weapon,
            outer_tower: self.outer_tower,
            turret_shot: self.turret_shot,
            after_crystal: room.aral_crystal_shattered(),
        }
    }
}

impl Room<'_> {
    pub(super) fn mitigate(
        &mut self,
        mut ctx: Contact,
        span: &mut ImpactSpan<'_>,
    ) -> Option<Mitigation> {
        let Contact {
            src,
            target_idx: i,
            amount: n,
            school,
            effect,
            origin,
            critical,
            basic_projectile_release_tick,
            ..
        } = ctx;
        // Effects without a separate launch operand sample after Stormguard,
        // before the tower's successive-hit amplification.
        ctx.nominal.get_or_insert(n);
        let t = &self.entities[i];
        // Travel, markers and contact sight still resolve. No barrier,
        // vampirism or health impact is due for the protected target.
        if t.kind == Kind::Hero && t.team != ctx.team && self.aral_platform_protects(i) {
            return None;
        }
        let events = span.tail();
        // A projectile can outlive its shooter. Retain its release kind
        // for the incoming rule and the published hit.
        let (source, source_kind) = ctx.source_index_and_kind(self);
        // ARAL and Rise tower amplification advances at impact, including a change
        // of hero target. A minion takes the amplified shot without resetting it.
        let turret_shot = (self.is_aral_lane() || self.is_5v5_enabled())
            && origin == crate::DamageOrigin::BasicAttack
            && source.is_some_and(|index| self.entities[index].kind == Kind::Tower);
        let n = if turret_shot {
            n * self.turret_multiplier(src)
        } else {
            n
        };
        let n = n * self.solo_rise_damage_multiplier(src, t, school, origin);
        let n = if school != DamageSchool::True && self.turret_backdoor_active(i) {
            n * 0.35
        } else {
            n
        };
        ctx.amount = n;
        let source_bonus_weapon =
            source.map_or(0., |idx| self.entities[idx].item_stats.bonus_weapon);
        if t.owner.is_some()
            && let Some(rule) = self
                .entities
                .component::<crate::heroes::engine::summon::AttackHealth>(i)
        {
            ctx.amount = rule.damage(self, &ctx, source_kind);
            if ctx.amount <= 0. {
                return None;
            }
        }
        let n = crate::items::passives::filter_incoming_damage(self, ctx, events)?;
        if n <= 0. {
            return None;
        }
        // Gythian Wall mitigates the hit before it spends a barrier.
        let n = if self.entities[i].type_id == EntityTemplate::Lance.as_raw() && self.is_aral_lane()
        {
            n * self.lance_guard_multiplier(i, src, events)
        } else {
            n
        };
        ctx.amount = n;
        self.entities.sync_shield_state(i, self.state.tick);
        let shield_before = self.entities.shield_state(i);
        let outer_tower = self.is_outer_tower(i);
        let remaining = self.spend_barriers(i, n);
        let (remaining, shield_after) =
            if self.hero_kit_enabled() || self.entities.hero_kit(i).is_some() {
                self.kit_modify_incoming_damage(
                    Contact {
                        amount: remaining,
                        ..ctx
                    },
                    events,
                )
            } else {
                self.entities.sync_shield_state(i, self.state.tick);
                (remaining, self.entities.shield_state(i))
            };
        self.entities.sync_shield_state(i, self.state.tick);
        let absorbed = (shield_before.barrier - shield_after.barrier).max(0.0)
            + (shield_before.fortified_health - shield_after.fortified_health).max(0.0);
        let effect = if origin == crate::DamageOrigin::BasicAttack
            && effect == ImpactEffect::Standard
            && let Some(index) = source
        {
            let empowered = self
                .entities
                .hero_kit(index)
                .is_some_and(|k| k.empowered_attacks > 0 && self.tick < k.empowered_until);
            match EntityTemplate::from_raw(self.entities[index].type_id) {
                Some(EntityTemplate::Glaive) if empowered => ImpactEffect::GlaiveAfterburn,
                Some(EntityTemplate::Lance) if self.is_aral_lane() => ImpactEffect::LanceStrike {
                    secondary: false,
                    empowered,
                },
                _ => effect,
            }
        } else {
            effect
        };
        let critical = critical
            || matches!(
                effect,
                ImpactEffect::GlaiveCleave | ImpactEffect::GlaiveTwistedCleave
            );
        let presentation = DamagePresentation {
            origin,
            school,
            source_kind,
            critical,
            basic_projectile_release_tick,
            unclamped_hp_damage: remaining,
            absorbed,
            shield_before,
            shield_after,
        };
        ctx.effect = effect;
        Some(Mitigation {
            contact: ctx,
            presentation,
            source_bonus_weapon,
            turret_shot,
            outer_tower,
        })
    }

    fn spend_barriers(&mut self, i: usize, n: f32) -> f32 {
        let remaining = {
            let ability = self.entities.ability_runtime_mut(i);
            let absorbed = if ability.status.barrier_until > self.state.tick {
                n.min(ability.status.barrier)
            } else {
                0.
            };
            ability.status.barrier -= absorbed;
            let remaining = n - absorbed;
            let remaining = if let Some(ref mut detonation) = ability.status.alpha_detonation
                && self.state.tick < detonation.release_tick
            {
                let absorbed = remaining.min(detonation.barrier);
                detonation.barrier -= absorbed;
                remaining - absorbed
            } else {
                remaining
            };
            let flask_absorbed = if self.state.tick < ability.status.flask_until {
                remaining.min(ability.status.flask_barrier)
            } else {
                0.
            };
            ability.status.flask_barrier -= flask_absorbed;
            let remaining = remaining - flask_absorbed;
            let remaining = if let Some(ref mut active) = ability.status.reflex
                && active.until > self.state.tick
            {
                let absorbed = remaining.min(active.barrier);
                active.barrier -= absorbed;
                remaining - absorbed
            } else {
                remaining
            };
            if let Some(channel) = ability.cast.as_mut().and_then(|c| c.verse.as_mut()) {
                let saved = channel.fortified.min(remaining * 0.5);
                channel.fortified -= saved;
                Ok(remaining - saved)
            } else {
                Err(remaining)
            }
        };
        match remaining {
            Ok(r) => r,
            Err(r) => crate::items::passives::apply_slumbering_fortify(
                &mut self.entities,
                i,
                r,
                self.state.tick,
            ),
        }
    }
}
