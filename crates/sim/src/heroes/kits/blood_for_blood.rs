//! ARAL 04, actor 1500. Blood for Blood displays elapsed cooldown
//! seconds on resource 3, even across a rank change (#24949..24957).

use crate::heroes::engine::{HeroKitContext, marks, seconds_to_ticks};
use crate::{AbilitySlot, Event, HeroAbilityEvent, ImpactEffect, ProgressionEvent, Room, TICK_HZ};
use halcyon_data::EntityTemplate;

#[cfg(test)]
mod vanguard;

const UNLEARNED_CAPACITY: f32 = 10.;
const PULSE: u64 = TICK_HZ / 10;
const ABILITY: &str = "Ability__Ardan__B";
const VANGUARD: &str = "Ability__Ardan__A";
const SLOT: AbilitySlot = AbilitySlot::B;

/// The ability engine has already evaluated the cooldown, including CDR.
/// Shift that deadline past the dash and its post-cast lock. The first
/// sample follows the shorter travel lock (#3573: 18.0 - 18.1).
pub(super) fn start(ctx: &mut HeroKitContext<'_, '_>, rank: u8, travel_ticks: u64) {
    let vars = ctx.vars(ABILITY, rank);
    let first = seconds_to_ticks(vars.var("PostTravelLock", [0.2; 5]));
    let delay = seconds_to_ticks(vars.var("PostCastCooldownLock", [0.3; 5]));
    let sample = ctx.tick + travel_ticks + first;
    ctx.room.entities.cooldown_mut(ctx.caster)[SLOT.idx()] += travel_ticks + delay;
    let capacity = ctx.room.blood_for_blood_capacity(ctx.caster);
    let kit = ctx.kit_or_insert();
    kit.blood_for_blood_at = Some(sample);
    kit.resource = capacity;
}

/// Each default attack adjusts the remaining cooldown even when the
/// ability is already ready. The observed operands change on rank-up:
/// #3676 -0.9, #24954 -0.85, #32976 -0.8.
pub(super) fn basic_attack(ctx: &mut HeroKitContext<'_, '_>, critical: bool) {
    let rank = ctx.room.entities.ability_ranks(ctx.caster)[SLOT.idx()];
    if rank == 0 {
        return;
    }
    let vars = ctx.vars(ABILITY, rank);
    let ratio = if critical {
        vars.var("CooldownReducPerBasicAttackCrit", [0.075; 5])
    } else {
        vars.var("CooldownReducPerBasicAttack", [0.05; 5])
    };
    reduce(ctx, ratio);
}

/// The extracted A profile grants half the meter to a max-rank ally cast.
/// The 04 player stopped at A4, so only the earlier ranks have wire samples.
pub(super) fn vanguard_overdrive(ctx: &mut HeroKitContext<'_, '_>, rank: u8) {
    let ratio = ctx
        .vars(VANGUARD, rank)
        .var("Overdrive_Vengeance_Gain", [0.5; 5]);
    if !ctx.room.uses_blood_for_blood_meter(ctx.caster) {
        ctx.add_resource(ctx.resource_max() * ratio);
    } else if ctx.room.entities.ability_ranks(ctx.caster)[SLOT.idx()] > 0 {
        reduce(ctx, ratio);
    }
}

fn reduce(ctx: &mut HeroKitContext<'_, '_>, ratio: f32) {
    let seconds = ctx.room.blood_for_blood_capacity(ctx.caster) * ratio;
    ctx.reduce_slot_cd_for_event(SLOT, seconds);
    // 04 #3675..77. The melee reduction precedes the victim's rage.
    // Overdrive casts have no attack anchor and append normally.
    ctx.after_impact(HeroAbilityEvent::BloodForBloodReduction {
        source: ctx.caster_id(),
        seconds,
    });
}

impl Room<'_> {
    /// ARAL 04 #3783..3790 and #41174..41181. Guarding is tied to
    /// the timed 518 mark, even after the barrier has been exhausted.
    pub(crate) fn vanguard_hit(
        &mut self,
        target: usize,
        effect: ImpactEffect,
        events: &mut Vec<Event>,
    ) {
        let Some(guard) = self
            .entities
            .hero_kit(target)
            .and_then(|kit| kit.marks.get(&marks::VANGUARD_GUARDED))
            .copied()
            .filter(|guard| guard.until > self.tick)
        else {
            return;
        };
        let Some(i) = self.index(guard.source_id) else {
            return;
        };
        if !self.uses_blood_for_blood_meter(i)
            || self.entities[i].team != self.entities[target].team
        {
            return;
        }
        let ranks = self.entities.ability_ranks(i);
        let rank = ranks[AbilitySlot::A.idx()];
        if rank == 0 || ranks[SLOT.idx()] == 0 {
            return;
        }
        let mut ctx = HeroKitContext::new(self, events, i);
        let vars = ctx.vars(VANGUARD, rank);
        // #97191/3 are already in the ally landing batch, and the four
        // Spellfire pulses through #97451 have no 521. A self-cast can
        // trigger immediately (#37364). Each later direct component counts.
        if !effect.triggers(crate::ecs::progression::Trigger::Vanguard)
            || (i != target
                && guard.until
                    == ctx.tick + seconds_to_ticks(vars.var("Barrier_Duration", [2.; 5])))
        {
            return;
        }
        let ratio = if target == i {
            // Keep +0 here. Negating it at the wire boundary produces
            // 0x80000000 for all 70 self-guard samples, including #3783.
            0.
        } else {
            -vars.var("VengenceGainWhenHit", [-0.05, -0.1, -0.15, -0.2, -0.3])
        };
        let seconds = ctx.room.blood_for_blood_capacity(i) * ratio;
        if seconds > 0. {
            ctx.reduce_slot_cd_for_event(SLOT, seconds);
        }
        let instance = ctx.room.state.next_id;
        ctx.room.state.next_id += 1;
        ctx.events.push(
            HeroAbilityEvent::VanguardHit {
                source: guard.source_id,
                seconds,
                instance,
            }
            .into(),
        );
    }

    pub(crate) fn uses_blood_for_blood_meter(&self, i: usize) -> bool {
        self.entities[i].type_id == EntityTemplate::Ardan.as_raw()
            && (self.is_aral_lane() || self.is_5v5_enabled())
    }

    fn blood_for_blood_capacity(&self, i: usize) -> f32 {
        let rank = self.entities.ability_ranks(i)[SLOT.idx()];
        if rank == 0 {
            return UNLEARNED_CAPACITY;
        }
        self.kit_wire_cooldowns(EntityTemplate::Ardan.as_raw(), SLOT, 0)
            [usize::from(rank.min(5) - 1)]
    }

    pub(crate) fn blood_for_blood_meter(&self, i: usize) -> (f32, f32) {
        let max = self.blood_for_blood_capacity(i);
        let value = if self.entities.ability_ranks(i)[SLOT.idx()] == 0 {
            0.
        } else if self.tick >= self.entities.cooldown(i)[SLOT.idx()] {
            max
        } else if let Some(kit) = self
            .entities
            .hero_kit(i)
            .filter(|k| k.blood_for_blood_at.is_some())
        {
            kit.resource.min(max)
        } else {
            max - (self.entities.cooldown(i)[SLOT.idx()] - self.tick) as f32 / TICK_HZ as f32
        };
        (value, max)
    }

    pub(crate) fn advance_blood_for_blood(&mut self, i: usize, events: &mut Vec<Event>) {
        let Some(due) = self
            .entities
            .hero_kit(i)
            .and_then(|kit| kit.blood_for_blood_at)
        else {
            return;
        };
        let remaining = self.entities.cooldown(i)[SLOT.idx()].saturating_sub(self.tick);
        if self.tick < due && remaining > 0 {
            return;
        }
        let id = self.entities[i].id;
        let max = self.blood_for_blood_capacity(i);
        let current = max - remaining as f32 / TICK_HZ as f32;
        let next = (remaining > 0).then_some(self.tick + PULSE);
        let kit = self.entities.hero_kit_or_insert(i);
        let delta = current - kit.resource;
        kit.blood_for_blood_at = next;
        kit.resource = if next.is_some() { current } else { 0. };
        events.push(
            ProgressionEvent::SecondaryResource {
                origin: crate::SecondaryOrigin::Effect,
                id,
                current,
                max,
                delta,
            }
            .into(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::World;

    #[test]
    fn vengeance_follows_cast_travel_rank_attack_and_gauntlet_reset() {
        let mut world = World::new(27, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        world.enable_builtin_hero_kits();
        world.entities[0].type_id = EntityTemplate::Ardan.as_raw();
        world.entities.set_ability_ranks(0, [1, 3, 0]);
        world.tick = 41;
        world.entities.cooldown_mut(0)[SLOT.idx()] = 41 + 18 * TICK_HZ;
        let mut events = Vec::new();
        start(&mut HeroKitContext::new(&mut world, &mut events, 0), 3, 2);
        assert!(events.is_empty());
        for t in 42..=47 {
            world.tick = t;
            world.advance_blood_for_blood(0, &mut events);
        }
        assert_eq!(events.len(), 1);
        let Event::Progression(ProgressionEvent::SecondaryResource { current, .. }) = events[0]
        else {
            panic!("missing first sample")
        };
        assert_eq!(current.to_bits(), 0xbdcc_cd00);
        assert_eq!(world.actor_secondary_resource(1), Some((current, 18.)));
        world.tick = 49;
        world.advance_blood_for_blood(0, &mut events);
        assert_eq!(world.actor_secondary_resource(1), Some((0., 18.)));
        let before = world.entities.cooldown(0)[SLOT.idx()];
        basic_attack(&mut HeroKitContext::new(&mut world, &mut events, 0), false);
        assert_eq!(before - world.entities.cooldown(0)[SLOT.idx()], 18);
        assert!(
            matches!(events.last(), Some(Event::HeroAbility(HeroAbilityEvent::BloodForBloodReduction { source: 1, seconds })) if seconds.to_bits() == 0x3f66_6667)
        );
        world.tick = 51;
        world.advance_blood_for_blood(0, &mut events);
        assert_eq!(world.actor_secondary_resource(1), Some((1., 18.)));
        world.entities.set_ability_ranks(0, [1, 4, 0]);
        world.tick = 53;
        world.advance_blood_for_blood(0, &mut events);
        let (value, max) = world.actor_secondary_resource(1).unwrap();
        assert!((value - 0.1).abs() < 0.00001 && max == 17.);
        HeroKitContext::new(&mut world, &mut events, 0).reset_slot_cd(SLOT);
        world.tick = 54;
        events.clear();
        world.advance_blood_for_blood(0, &mut events);
        assert_eq!(world.actor_secondary_resource(1), Some((17., 17.)));
        world.tick = 56;
        world.advance_blood_for_blood(0, &mut events);
        assert_eq!(events.len(), 1);
    }
}
