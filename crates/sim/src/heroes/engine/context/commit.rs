//! Callbacks can inspect the post-debit resource and remaining charges.
//! A rejected callback rolls back the reservation and its resource events.
//! Ability callbacks must reject before writing gameplay effects.
use super::{AbilitySlot, CooldownAt, Event, HeroKitContext, ResourceKind, Room, ValidatedKitCast};

struct HeldKit {
    resource: f32,
    initialized: bool,
    charges: u8,
    charges_initialized: bool,
    regen_at: u64,
    charge_cooldown: Option<u64>,
}

struct Reservation {
    caster: usize,
    slot: AbilitySlot,
    energy: f32,
    cooldown: u64,
    kit: Option<HeldKit>,
    event_count: usize,
}

impl Reservation {
    fn capture(room: &Room<'_>, cast: &ValidatedKitCast, event_count: usize) -> Self {
        let i = cast.caster;
        let slot = cast.slot;
        let kit = room.entities.hero_kit(i).map(|k| HeldKit {
            resource: k.resource,
            initialized: k.resource_initialized,
            charges: k.charges[slot.idx()],
            charges_initialized: k.charges_initialized[slot.idx()],
            regen_at: k.charge_regen_at[slot.idx()],
            charge_cooldown: k.charge_cooldown,
        });
        Self {
            caster: i,
            slot,
            energy: room.entities.energy(i),
            cooldown: room.entities.cooldown(i)[slot.idx()],
            kit,
            event_count,
        }
    }

    fn restore(self, room: &mut Room<'_>, events: &mut Vec<Event>) {
        let i = self.caster;
        let idx = self.slot.idx();
        events.truncate(self.event_count);
        room.entities.set_energy_accounted(
            i,
            self.energy,
            crate::ecs::actors::SilentVitalsReason::CastReservationRollback,
        );
        room.entities.cooldown_mut(i)[idx] = self.cooldown;
        if let Some(old) = self.kit {
            let k = room.entities.hero_kit_or_insert(i);
            k.resource = old.resource;
            k.resource_initialized = old.initialized;
            k.charges[idx] = old.charges;
            k.charges_initialized[idx] = old.charges_initialized;
            k.charge_regen_at[idx] = old.regen_at;
            k.charge_cooldown = old.charge_cooldown;
        } else {
            room.entities.clear_hero_kit(i);
        }
    }
}

impl Room<'_> {
    /// Charge the validated price at the selected phase. Energy travels on the
    /// cast cue, while secondary bars publish the actual change in balance.
    pub(crate) fn debit_cast_resource(
        &mut self,
        i: usize,
        resource: ResourceKind,
        cost: f32,
    ) -> Option<crate::ProgressionEvent> {
        if cost == 0. {
            return None;
        }
        match resource {
            ResourceKind::Energy => {
                self.entities.set_energy_accounted(
                    i,
                    (self.entities.energy(i) - cost).max(0.0),
                    crate::ecs::actors::SilentVitalsReason::CastEnergyPayment,
                );
                None
            }
            ResourceKind::None => None,
            _ => {
                let cur = self.kit_resource_value(i);
                let next = (cur - cost).clamp(0., self.kit_resource_max(i));
                self.update_kit_resource(i, next, next - cur, crate::SecondaryOrigin::Effect)
            }
        }
    }

    /// The target, variant and price are from one release-time check. No
    /// kit selection or value evaluation is repeated during commitment.
    pub(crate) fn kit_commit_cast(
        &mut self,
        validated: ValidatedKitCast,
        events: &mut Vec<Event>,
    ) -> Result<(), &'static str> {
        let reservation = Reservation::capture(self, &validated, events.len());
        if let Err(err) = self.execute_validated_cast(validated, events) {
            reservation.restore(self, events);
            return Err(err);
        }
        Ok(())
    }

    fn execute_validated_cast(
        &mut self,
        validated: ValidatedKitCast,
        events: &mut Vec<Event>,
    ) -> Result<(), &'static str> {
        let ValidatedKitCast {
            caster: i,
            slot,
            target,
            ability: ab,
            spec,
            recast_stage,
            cooldown_at,
            charge,
            rank: eval_rank,
            cost,
            cooldown_ticks: cd_ticks,
            ..
        } = validated;
        if recast_stage.is_some() {
            let prev_recast_until = self
                .entities
                .hero_kit(i)
                .map_or(0, |k| k.recast_until[slot.idx()]);
            let prev_stage = self
                .entities
                .hero_kit(i)
                .map_or(0, |k| k.step_stage[slot.idx()]);
            let mut ctx = HeroKitContext::new(self, events, i);
            let handled = if let Some(custom) = ab.custom_exec {
                custom(&mut ctx, slot, eval_rank, target)?
            } else {
                false
            };
            if !handled {
                ctx.exec_primitives(ab.ability_id, slot, eval_rank, target, ab.effects);
                // Declarative recast variants (e.g. Inara C2) consume the recast window unless
                // their own primitives explicitly opened a new stage or window.
                let unchanged = ctx.kit().is_some_and(|k| {
                    k.recast_until[slot.idx()] == prev_recast_until
                        && k.step_stage[slot.idx()] == prev_stage
                });
                if unchanged {
                    ctx.clear_recast(slot);
                }
            }
            let still_recast = ctx
                .kit()
                .is_some_and(|k| ctx.tick < k.recast_until[slot.idx()]);
            if !still_recast && cooldown_at == CooldownAt::Release {
                let tick = ctx.tick;
                let existing = ctx.room.entities.cooldown(i)[slot.idx()];
                let next_cd = existing.max(tick + cd_ticks);
                ctx.room.entities.cooldown_mut(i)[slot.idx()] = next_cd;
            }
            return Ok(());
        }

        if let Some(change) = self.debit_cast_resource(i, spec.resource, cost) {
            events.push(change.into());
        }

        if let Some(charge) = charge {
            let tick = self.tick;
            let k = self.entities.hero_kit_or_insert(i);
            k.charges[slot.idx()] = charge.remaining;
            k.charges_initialized[slot.idx()] = true;
            if k.charge_regen_at[slot.idx()] <= tick {
                k.charge_regen_at[slot.idx()] = tick + cd_ticks.max(1);
            }
            self.entities.cooldown_mut(i)[slot.idx()] = tick + charge.interval;
        } else if cooldown_at == CooldownAt::ChargeEnd {
            self.entities.hero_kit_or_insert(i).charge_cooldown = Some(cd_ticks);
        } else if matches!(cooldown_at, CooldownAt::Release | CooldownAt::RecastEnd) {
            let tick = self.tick;
            self.entities.cooldown_mut(i)[slot.idx()] = tick + cd_ticks;
        }

        let mut ctx = HeroKitContext::new(self, events, i);
        ctx.execute_bound_ability(ab, spec, slot, eval_rank, target)
    }
}
