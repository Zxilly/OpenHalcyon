//! A request can cancel either an unreleased windup or a controller that
//! already owns the cast. Only the latter may finish a deferred cooldown.
use super::{
    AbilitySlot, Cast, CastTarget, CombatEvent, Command, Event, Hero, HeroAbilityEvent,
    HeroKitContext, Room,
};

/// A native single-button confirmation replaces an unflushed cast start.
/// An upfront payment already committed by that start is still owed on wire.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CancelledWindup {
    pub unpublished_energy_spent: Option<f32>,
}

impl Cast {
    pub(crate) fn survives_order(self, cmd: Command, tick: u64) -> bool {
        matches!(cmd, Command::MoveTo(_) | Command::Attack(_) | Command::Stop)
            && (self.hero_kit_rank.is_some() || self.release <= tick)
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum NativeCancel {
    Unsupported,
    Windup,
    Recast,
    Barrage,
    Charge,
    Suppression,
    Whirlwind,
}

impl NativeCancel {
    pub(super) fn for_slot(hero: Option<Hero>, slot: AbilitySlot) -> Self {
        use AbilitySlot::{A, B, C};
        match (hero, slot) {
            (Some(Hero::Skye), A) => Self::Barrage,
            (Some(Hero::Ylva), A) => Self::Charge,
            (Some(Hero::Saw), B) => Self::Suppression,
            // Karas's blade belongs to the projectile system once released.
            (Some(Hero::Karas), A) => Self::Windup,
            (Some(Hero::Rona), C) => Self::Whirlwind,
            (Some(Hero::Miho), B) | (Some(Hero::Shin), C) => Self::Recast,
            _ => Self::Unsupported,
        }
    }
}

impl Room<'_> {
    fn pending_cast_index(
        &self,
        actor: u32,
        slot: AbilitySlot,
        target: CastTarget,
    ) -> Option<usize> {
        let i = self.index(actor)?;
        let cast = self.entities.cast(i)?;
        (self.entities.hp(i) > 0. && (cast.slot, cast.target) == (slot, target)).then_some(i)
    }

    /// A human cancel is scoped to the target selected in the original request.
    pub fn cancel_cast(&mut self, actor: u32, slot: AbilitySlot, target: CastTarget) -> bool {
        let Some(i) = self.pending_cast_index(actor, slot, target) else {
            return false;
        };
        self.cancel_pending_cast(i);
        true
    }

    /// The requesting client and witnesses receive an immediate confirmation.
    /// A second cancellation event would close any same-tick retry.
    pub fn cancel_requested_windup(
        &mut self,
        actor: u32,
        slot: AbilitySlot,
        target: CastTarget,
    ) -> Option<CancelledWindup> {
        let i = self.pending_cast_index(actor, slot, target)?;
        self.take_windup(i, slot)
    }

    pub(super) fn cancellation(&self, i: usize, slot: AbilitySlot) -> Event {
        CombatEvent::CastCancelled {
            source: self.entities[i].id,
            slot,
        }
        .into()
    }

    pub(crate) fn interrupt_cast(&mut self, i: usize) -> Option<Event> {
        let c = self.entities.take_cast(i, self.state.tick)?;
        Some(self.cancellation(i, c.slot))
    }

    pub(crate) fn cancel_pending_cast(&mut self, i: usize) {
        if let Some(event) = self.interrupt_cast(i) {
            self.state.pending_item_events.push(event);
        }
    }

    // The native request confirms cancellation itself. Suppress just the
    // current unflushed start, keeping any earlier cast/cancel pair intact.
    pub(crate) fn cancel_native_windup(&mut self, i: usize, slot: AbilitySlot) -> bool {
        self.take_windup(i, slot).is_some()
    }

    fn take_windup(&mut self, i: usize, slot: AbilitySlot) -> Option<CancelledWindup> {
        let cast = self.entities.cast(i).filter(|c| c.slot == slot)?;
        let actor = self.entities[i].id;
        self.entities.take_cast(i, self.state.tick);
        let mut cancelled = CancelledWindup::default();
        let pending = &mut self.state.pending_item_events;
        let Some(index) = pending.iter().rposition(|ev| {
            matches!(ev, Event::Combat(CombatEvent::CastStarted {
                source, slot: started, target, ..
            }) if *source == actor && *started == slot && *target == cast.target)
        }) else {
            return Some(cancelled);
        };
        if let Event::Combat(CombatEvent::CastStarted { energy_spent, .. }) = pending.remove(index)
        {
            cancelled.unpublished_energy_spent = energy_spent;
        }
        // Varya pays through the warning/queue cue. A suppressed start must
        // neither arm the warning later nor discard that resource delta.
        if let Some(index) = pending.iter().rposition(|event| match *event {
            Event::HeroAbility(HeroAbilityEvent::VaryaStormStarted { source, .. }) => {
                source == actor && slot == AbilitySlot::C
            }
            Event::HeroAbility(HeroAbilityEvent::VaryaSpearStarted { source, target, .. }) => {
                source == actor && slot == AbilitySlot::A && target == cast.target
            }
            _ => false,
        }) && let Event::HeroAbility(
            HeroAbilityEvent::VaryaStormStarted { cost, .. }
            | HeroAbilityEvent::VaryaSpearStarted { cost, .. },
        ) = pending.remove(index)
        {
            cancelled.unpublished_energy_spent = (cost > 0.).then_some(cost);
        }
        Some(cancelled)
    }

    /// Cancel a live windup, channel or recast window owned by the selected slot.
    pub fn cancel_native_ability(&mut self, actor_id: u32, slot: AbilitySlot) -> bool {
        let Some(i) = self.index(actor_id) else {
            return false;
        };
        match self
            .cast_policy(self.entities[i].type_id, slot)
            .native_cancel
        {
            NativeCancel::Unsupported => false,
            NativeCancel::Windup => self.cancel_native_windup(i, slot),
            NativeCancel::Barrage => self.cancel_skye_barrage(actor_id),
            NativeCancel::Charge => self.cancel_ylva_charge(actor_id),
            NativeCancel::Suppression => self.cancel_saw_suppressing_fire(actor_id),
            NativeCancel::Whirlwind => {
                let pending = self.cancel_native_windup(i, slot);
                self.cancel_rona_whirlwind(actor_id) || pending
            }
            NativeCancel::Recast => {
                let pending = self.cancel_native_windup(i, slot);
                if self.actor_ability_recast_stage(actor_id, slot).is_none() {
                    return pending;
                }
                let mut events = Vec::new();
                HeroKitContext::new(self, &mut events, i).clear_recast(slot);
                self.state.pending_item_events.extend(events);
                true
            }
        }
    }
}
