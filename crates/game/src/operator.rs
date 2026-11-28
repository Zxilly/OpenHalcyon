//! Client request vocabulary for automated operators of a native seat.
//!
//! An operator (for example a test client that lets the built-in hero policy
//! play its own seat) must encode each policy intention as the request a
//! native client would send. These lookups expose the server's own ability
//! request catalog, so an operator never guesses selectors or input forms.

use halcyon_sim::AbilitySlot;
use serde::Serialize;

/// Client input accepted by one hero ability request selector.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AbilityRequestInput {
    /// A ground point.
    Point,
    /// An enemy actor.
    TargetActor,
    /// An allied actor, or the caster when no ally is near the tapped point.
    AllyOrSelf,
    /// The caster only; the request's point is ignored.
    SelfOnly,
    /// A ground point, or the caster.
    PointOrSelf,
    /// A ground point, or an actor.
    PointOrTarget,
}

impl AbilityRequestInput {
    /// True when `0x0412 RequestPointAbility` carries this input's point.
    pub const fn accepts_point(self) -> bool {
        matches!(self, Self::Point | Self::PointOrSelf | Self::PointOrTarget)
    }

    /// True when `0x0411 RequestTargetAbility` carries this input's actor.
    pub const fn accepts_target(self) -> bool {
        matches!(
            self,
            Self::TargetActor | Self::AllyOrSelf | Self::PointOrTarget
        )
    }
}

/// Primary request selector and accepted input for a hero template's ability slot.
///
/// Returns `None` when the server catalog has no primary request for the slot.
pub fn primary_ability_request(
    hero_template: u16,
    slot: AbilitySlot,
) -> Option<(u8, AbilityRequestInput)> {
    crate::abilities::catalog::primary_request(hero_template, slot)
}

/// `0x0436 RequestUpgradeAbility` byte for a hero template's ability slot.
///
/// Returns `None` when neither the catalog nor the native learn table accepts
/// a learn request for the slot.
pub fn ability_learn_request(hero_template: u16, slot: AbilitySlot) -> Option<u8> {
    crate::abilities::catalog::operator_learn_request(hero_template, slot)
}
