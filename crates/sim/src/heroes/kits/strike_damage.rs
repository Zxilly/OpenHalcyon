//! Snapshot weapon and crystal values together at the kit's chosen
//! contact or release point. Defense and on-hit effects remain live.
use super::HeroKitContext;
use crate::heroes::engine::ValueSpec;
use crate::{DamageSchool, ImpactEffect};

#[derive(Clone, Copy)]
pub(super) struct StrikeDamage {
    pub(super) weapon: f32,
    pub(super) crystal: f32,
}

/// Gwen #7966 and #7970 put the rank term in the weapon hit. Ardan
/// #31023 and Rona #5015 put it in the crystal hit.
pub(super) enum Base {
    Weapon,
    Crystal,
}

impl Base {
    pub(super) fn sample(
        self,
        ctx: &HeroKitContext<'_, '_>,
        ability: &'static str,
        rank: u8,
        formula: ValueSpec,
    ) -> StrikeDamage {
        let mut inputs = ctx.eval_inputs();
        let total = ctx.eval_with_inputs(ability, rank, formula, inputs);
        match self {
            Self::Weapon => {
                inputs.cp = 0.;
                let weapon = ctx.eval_with_inputs(ability, rank, formula, inputs);
                StrikeDamage {
                    weapon,
                    crystal: total - weapon,
                }
            }
            Self::Crystal => {
                inputs.wp = 0.;
                inputs.bonus_wp = 0.;
                let crystal = ctx.eval_with_inputs(ability, rank, formula, inputs);
                StrikeDamage {
                    weapon: total - crystal,
                    crystal,
                }
            }
        }
    }
}

/// Empowered strikes run weapon item procs. The hero's ordinary attack
/// reward is replaced by the ability's own effect at contact.
pub(super) enum Weapon {
    Ability(ImpactEffect),
    Empowered(ImpactEffect),
}

impl StrikeDamage {
    pub(super) fn apply(
        self,
        ctx: &mut HeroKitContext<'_, '_>,
        victim: usize,
        scale: f32,
        weapon: Weapon,
        crystal: ImpactEffect,
    ) {
        let (effect, basic) = match weapon {
            Weapon::Ability(effect) => (effect, false),
            Weapon::Empowered(effect) => (effect, true),
        };
        ctx.deal_scaled_damage_with_effect(
            victim,
            (self.weapon, scale),
            DamageSchool::Weapon,
            0.,
            basic,
            effect,
        );
        ctx.deal_scaled_damage_with_effect(
            victim,
            (self.crystal, scale),
            DamageSchool::Crystal,
            0.,
            false,
            crystal,
        );
    }

    /// ARAL 04 #5361..64 and #45365..71. Each component rounds before
    /// mitigation. Ordinary attack rewards precede the crystal contact.
    pub(super) fn rounded_attack(
        self,
        ctx: &mut HeroKitContext<'_, '_>,
        victim: usize,
        scale: f32,
        crystal: ImpactEffect,
    ) {
        ctx.deal_replacement_attack(victim, (self.weapon * scale).round());
        ctx.deal_damage_with_effect(
            victim,
            (self.crystal * scale).round(),
            DamageSchool::Crystal,
            0.,
            false,
            crystal,
        );
    }
}
