//! Damage semantics shared by the producer and its responders. Sight and
//! wire presentation have their own independent contracts.
use super::Receipt;
use crate::{ImpactEffect, Kind, Room};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Trigger {
    Spellfire,
    Vanguard,
}

impl ImpactEffect {
    pub(crate) fn triggers(self, trigger: Trigger) -> bool {
        // 04 #76930..77765. Four Hellfire ticks overlap a single Spellfire
        // interval. The item ticks themselves also cannot renew the burn.
        // #97191..97451 has no 521 on any Spellfire tick.
        !matches!(
            (self, trigger),
            (Self::RingoHellfireBurn, Trigger::Spellfire)
                | (Self::SpellfireBurn, Trigger::Spellfire | Trigger::Vanguard)
        )
    }

    /// #64909..64921 separates the snap and the first pool pulse.
    /// Spellfire shares the direct component's sample in #75342..46.
    pub(crate) fn periodic_gift_sample(self) -> bool {
        matches!(
            self,
            Self::LorelaiFishFood { snap: false, .. }
                | Self::RonaRupturedGround
                | Self::RonaRedMist
                | Self::RingoHellfireBurn
        )
    }

    pub(crate) fn reports_damage_school(self) -> bool {
        // Device hit, 041E type 3. Its owner gets only the all-school total.
        self != Self::ScoutTrap
    }
}

impl Receipt {
    pub(super) fn gift_count(&self) -> u8 {
        // #38449..53. The first victim is both parties to the returning
        // splash. Both heals refer to the same sample before the hit.
        if self.contact.effect == ImpactEffect::SpikedBrewSplash && self.contact.src == self.target
        {
            2
        } else {
            1
        }
    }

    pub(super) fn score(&self, room: &mut Room<'_>) {
        let hit = self.contact;
        let amount = room.impact_damage(self.presentation, self.hp_loss);
        let enemy = hit.team != self.victim_team;
        // ARAL 04 #25686 is 272.5 from 1500 to allied turret 2007.
        // 048D includes it in 1500's turret column and the match-wide sum.
        // No independent team split is available for this splash.
        let allied_turret = room.is_aral_lane()
            && self.kind == Kind::Tower
            && hit.effect == ImpactEffect::SpikedBrewSplash;
        if hit.team < 2 && matches!(self.kind, Kind::Tower | Kind::Crystal) {
            if enemy {
                room.state.team_scores[usize::from(hit.team)]
                    .structure_damage
                    .hit(self.kind, self.presentation.source_kind, amount);
            }
            if enemy || allied_turret {
                room.state
                    .structure_damage
                    .hit(self.kind, self.presentation.source_kind, amount);
            }
        }

        // The personal column excludes crystals in all seven complete ARAL
        // reports. #38451 and #96745 exclude returning self-damage as well.
        if (enemy || allied_turret)
            && hit.src != self.target
            && !(room.is_aral_lane() && self.kind == Kind::Crystal)
            && let Some(score) = hit
                .src
                .checked_sub(1)
                .and_then(|slot| room.state.scores.get_mut(slot as usize))
        {
            score.hit(self.kind, amount, hit.school, hit.effect);
        }
    }
}
