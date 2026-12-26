//! Effects attached to a live actor. Follow the actor by ID and select
//! any surrounding victims again on each pulse.
use super::{HeroKitContext, KitEffect, KitEffectKind, seconds_to_ticks};
use crate::periodic::Periodic;
use crate::{AbilitySlot, DamageSchool, ImpactEffect, Kind, TICK_HZ};
use serde::Serialize;

pub(crate) use crate::periodic::Tail;

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct OverTime {
    target: u32,
    clock: Periodic,
    rule: Repeating,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct Repeating {
    slot: AbilitySlot,
    amount: Amount,
    action: Action,
    interval: u64,
    tail: Tail,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) enum Amount {
    FanTheFlames,
    // Preserve the numeric state digest of existing fixed-amount effects.
    #[serde(untagged)]
    Fixed(f32),
}

impl From<f32> for Amount {
    fn from(value: f32) -> Self {
        Self::Fixed(value)
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
enum Action {
    Heal,
    Damage(Damage),
    SpeedAura {
        controller: u8,
        mark: u8,
        radius: f32,
        duration: f32,
    },
}

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct Damage {
    school: DamageSchool,
    effect: ImpactEffect,
    non_hero: f32,
    pierce: f32,
    splash: Option<Splash>,
}

/// An area centered on a moving unit. Secondary contacts have stable actor
/// order. The caller decides where the direct target occurs in that order.
#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct Splash {
    radius: f32,
}

impl Splash {
    pub fn new(radius: f32) -> Self {
        Self { radius }
    }

    pub fn surrounding(self, ctx: &HeroKitContext<'_, '_>, center: usize) -> Vec<usize> {
        let origin = ctx.room.entities.position(center);
        let team = ctx.caster_team();
        ctx.room
            .entities
            .iter()
            .enumerate()
            .filter_map(|(i, actor)| {
                (i != center
                    && actor.team != team
                    && matches!(
                        actor.kind,
                        Kind::Hero | Kind::Minion | Kind::Neutral | Kind::Tower | Kind::Crystal
                    )
                    && ctx.room.entities.hp(i) > 0.
                    && !ctx.room.is_untargetable(i)
                    && ctx.room.entities.position(i).dist(origin) <= self.radius)
                    .then_some(i)
            })
            .collect()
    }
}

impl Damage {
    pub fn new(school: DamageSchool) -> Self {
        Self {
            school,
            effect: ImpactEffect::Standard,
            non_hero: 1.,
            pierce: 0.,
            splash: None,
        }
    }

    pub fn non_hero(mut self, multiplier: f32) -> Self {
        self.non_hero = multiplier;
        self
    }

    pub fn impact(mut self, effect: ImpactEffect, pierce: f32) -> Self {
        self.effect = effect;
        self.pierce = pierce;
        self
    }

    pub fn splash(mut self, area: Splash) -> Self {
        self.splash = Some(area);
        self
    }

    fn hit(self, ctx: &mut HeroKitContext<'_, '_>, target: usize, amount: f32) {
        if ctx.room.entities.hp(target) <= 0. {
            return;
        }
        let factor = if ctx.room.entities[target].kind == Kind::Hero {
            1.
        } else {
            self.non_hero
        };
        ctx.deal_damage_with_effect(
            target,
            amount * factor,
            self.school,
            self.pierce,
            false,
            self.effect,
        );
    }
}

impl Repeating {
    pub fn damage(
        slot: AbilitySlot,
        amount: impl Into<Amount>,
        damage: Damage,
        tail: Tail,
    ) -> Self {
        Self {
            slot,
            amount: amount.into(),
            action: Action::Damage(damage),
            interval: TICK_HZ,
            tail,
        }
    }

    pub fn heal(slot: AbilitySlot, amount: f32, tail: Tail) -> Self {
        Self {
            slot,
            amount: Amount::Fixed(amount),
            action: Action::Heal,
            interval: TICK_HZ,
            tail,
        }
    }

    /// A moving source periodically grants a decaying speed effect.
    /// Recipients keep the grant's own lifetime after leaving the area.
    pub fn speed_aura(
        slot: AbilitySlot,
        controller: u8,
        mark: u8,
        radius: f32,
        amount: f32,
        duration: f32,
    ) -> Self {
        Self {
            slot,
            amount: Amount::Fixed(amount),
            action: Action::SpeedAura {
                controller,
                mark,
                radius,
                duration,
            },
            interval: TICK_HZ,
            tail: Tail::BeforeExpiry,
        }
    }

    pub fn every(mut self, ticks: u64) -> Self {
        self.interval = ticks;
        self
    }

    pub fn attach(self, ctx: &mut HeroKitContext<'_, '_>, target: usize, duration: f32) {
        self.attach_after(ctx, target, duration, self.interval);
    }

    pub fn attach_after(
        self,
        ctx: &mut HeroKitContext<'_, '_>,
        target: usize,
        duration: f32,
        first: u64,
    ) {
        let ticks = seconds_to_ticks(duration);
        if target >= ctx.room.entities.len()
            || matches!(self.amount, Amount::Fixed(value) if value <= 0.)
            || ticks == 0
        {
            return;
        }
        if let Action::SpeedAura { controller, .. } = self.action
            && ctx.add_mark(target, controller, 1, 1, duration) == 0
        {
            return;
        }
        let position = ctx.room.entities.position(target);
        let effect = OverTime {
            target: ctx.room.entities[target].id,
            clock: Periodic::new(ctx.tick, self.interval, ticks).first_after(first),
            rule: self,
        };
        ctx.spawn_effect(KitEffectKind::OverTime(effect), position, position);
    }

    /// Keep the first application's snapshot and interval. A different caster,
    /// slot, effect or target always starts a separate series.
    pub fn refresh_or_attach(self, ctx: &mut HeroKitContext<'_, '_>, target: usize, duration: f32) {
        let owner = ctx.caster_id();
        let target_id = ctx.room.entities[target].id;
        let ecs = &mut ctx.room.entities.ecs;
        let mut query = ecs.query::<&mut KitEffect>();
        for mut effect in query.iter_mut(ecs) {
            if effect.owner_id == owner
                && let KitEffectKind::OverTime(active) = &mut effect.kind
                && active.target == target_id
                && active.clock.end() >= ctx.tick
                && active.rule.slot == self.slot
                && active.rule.action.same_effect(self.action)
            {
                active.clock.refresh(ctx.tick, seconds_to_ticks(duration));
                return;
            }
        }
        self.attach(ctx, target, duration);
    }
}

impl Action {
    fn same_effect(self, next: Self) -> bool {
        match (self, next) {
            (Self::Heal, Self::Heal) => true,
            (Self::Damage(a), Self::Damage(b)) => a.effect == b.effect,
            (Self::SpeedAura { mark: a, .. }, Self::SpeedAura { mark: b, .. }) => a == b,
            _ => false,
        }
    }
}

impl OverTime {
    /// ARAL 02 #18323..18410. Rollout takes Lance from 13.533 to 14.016
    /// away between pulses. The second pulse already excludes him.
    pub fn samples_movement(&self, tick: u64) -> bool {
        matches!(self.rule.action, Action::SpeedAura { .. })
            && self
                .clock
                .next_due(self.rule.tail)
                .is_some_and(|due| due <= tick)
    }

    pub fn end(self) -> u64 {
        self.clock.end()
    }

    pub fn advance(&mut self, ctx: &mut HeroKitContext<'_, '_>) -> bool {
        // A moving aura needs its live controller, even between samples.
        // A DoT already attached to a victim can outlive its caster.
        if let Action::SpeedAura { controller, .. } = self.rule.action
            && !ctx
                .room
                .index(self.target)
                .is_some_and(|i| ctx.mark_stacks(i, controller) != 0)
        {
            return false;
        }
        while let Some(pulse) = self.clock.take_due(ctx.tick, self.rule.tail) {
            let Some(target) = ctx
                .room
                .index(self.target)
                .filter(|&i| ctx.room.entities.hp(i) > 0.)
            else {
                return false;
            };
            let amount = match self.rule.amount {
                Amount::Fixed(value) => value * pulse.scale(),
                Amount::FanTheFlames => {
                    let seconds = self.rule.interval as f32 / TICK_HZ as f32 * pulse.scale();
                    crate::heroes::kits::skaarf::burn_damage(ctx, seconds)
                }
            };
            match self.rule.action {
                Action::Heal => {
                    ctx.heal_unit(target, amount);
                }
                Action::SpeedAura {
                    mark,
                    radius,
                    duration,
                    ..
                } => {
                    let center = ctx.room.entities.position(target);
                    let mut allies = ctx.allies_in_radius(center, radius, true, true);
                    ctx.heroes_first_descending(&mut allies);
                    for ally in allies {
                        ctx.add_decaying_speed_mark(ally, mark, amount, duration);
                    }
                }
                Action::Damage(hit) => {
                    if let Some(area) = hit.splash {
                        for victim in area.surrounding(ctx, target) {
                            hit.hit(ctx, victim, amount);
                        }
                    }
                    hit.hit(ctx, target, amount);
                }
            }
        }
        // An off-phase refresh can still extend the clock after the last full
        // pulse. Keep the attachment available until the expiry boundary.
        ctx.tick < self.clock.end()
    }
}
