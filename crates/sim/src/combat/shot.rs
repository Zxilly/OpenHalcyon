//! A released weapon can gain or lose its bonus in flight. Targeting and
//! critical selection are final at release, while each projectile takes
//! its own armor, bonus and vamp sample when it arrives.
use super::{Area, SpellEffect};
use crate::heroes::engine::{BeforeShotFn, HeroKitContext};
use crate::{Event, ImpactEffect, Room};
mod launch;
mod windup;
pub(crate) use windup::{Payload, Split, WeaponPlay};
pub(super) use windup::{Phase, Reservation};
#[cfg(test)]
mod tests;
pub use launch::BasicLaunch;
pub(crate) use launch::{HeroWindup, Launch};

pub(crate) struct Boost {
    pub scale: f32,
    pub crystal: f32,
    pub effect: ImpactEffect,
}

#[derive(Clone, Copy)]
pub(crate) struct Weapon {
    pub damage: f32,
    pub critical: bool,
    pub primary: bool,
    pub released_at: Option<u64>,
}

/// Only the opening component owns the unspent weapon. A closing hit can
/// observe the pre-contact health cap but cannot issue another component.
#[derive(Clone, Copy)]
pub(crate) enum Part {
    Bonus(Weapon),
    Weapon {
        opening_hp: f32,
    },
    /// A synchronous weapon-first attack retains its own finishing scope.
    Strike(crate::ecs::progression::StrikeContact),
}

impl SpellEffect {
    pub(super) fn prepare_shot(
        &mut self,
        world: &mut Room<'_>,
        source: usize,
        target: usize,
        rule: BeforeShotFn,
        events: &mut Vec<Event>,
    ) -> Option<Part> {
        let raw = self.nominal?;
        let mut ctx = HeroKitContext::new(world, events, source);
        let boost = rule(&ctx, target);
        let raw = raw * boost.as_ref().map_or(1., |b| b.scale);
        self.nominal = Some(raw);
        // 04 #97545..97603. Bonesaw gains a layer during flight.
        let attacker = &ctx.room.entities[source];
        let pierce =
            attacker.item_stats.armor_pierce + ctx.room.kit_bonus_stats(source).armor_pierce;
        let defense = ctx.room.kit_bonus_stats(target);
        let armor = (ctx.room.shot_armor(target) + defense.armor_flat) * (1. + defense.armor_pct);
        self.damage = ctx.room.weapon_after_armor(attacker, raw, armor, pierce);

        let boost = boost?;
        let opening_hp = ctx.room.entities.hp(target);
        let weapon = Weapon {
            damage: self.damage,
            critical: self.critical,
            primary: !matches!(self.area, Area::RingoSplit(_)),
            released_at: self.basic_projectile_release_tick,
        };
        ctx.deal_attack_bonus(target, boost, weapon);
        Some(Part::Weapon { opening_hp })
    }
}
