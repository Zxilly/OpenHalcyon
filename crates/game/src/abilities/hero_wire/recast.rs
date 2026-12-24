//! A single recast window supplies the live cue, late join and early
//! cancellation. The simulation owns the actual button and cooldown.
use super::{
    AbilityWireState, ActiveRecast, BuffDefinition, Message, ProjectileScope, TICK_HZ, packets,
};

#[derive(Clone, Copy, Debug)]
pub(super) enum Signal {
    /// Explicitly replace and restore the primary selector.
    Override,
    /// The client already knows the secondary selector.
    Direct,
    /// The client uses a status to advertise the remaining opportunity.
    Marker {
        definition: BuffDefinition,
        instance: u32,
    },
}

impl Signal {
    pub(super) fn select(
        ability: &str,
        scope: ProjectileScope,
        state: &mut AbilityWireState,
    ) -> Self {
        match ability {
            // ARAL 02 #17381 and #17611. Cancel this specific instance
            // on consumption. The independent 1167 remains active.
            "Ability__Inara__C" if scope == ProjectileScope::Aral => Self::Marker {
                definition: BuffDefinition::InaraCHasDashAvailable,
                instance: state.alloc_buff(),
            },
            // CE ARAL 01/02/03/06/09 plays these directly (0415/0416).
            // Rona's 10/11/12 -> 3 attack override belongs to her buff.
            "Ability__Rona__B" | "Ability__Amael__A" | "Ability__Ylva__A" | "Ability__Inara__C"
            | "Ability__Lyra__A" | "Ability__Idris__C" | "Ability__Varya__B" => Self::Direct,
            _ => Self::Override,
        }
    }
}

impl AbilityWireState {
    /// Observers can see a declared actor's timed status. They have no
    /// ability bar on which to install a player-only button override.
    pub(crate) fn resume_markers(
        &self,
        tick: u64,
        declared: impl Fn(u32) -> bool,
        out: &mut Vec<Message>,
    ) {
        for recast in &self.recasts {
            if matches!(recast.signal, Signal::Marker { .. }) && declared(recast.caster_id) {
                out.extend(recast.open_message(tick));
            }
        }
    }
}

impl ActiveRecast {
    pub(super) fn open_message(&self, tick: u64) -> Option<Message> {
        if tick >= self.expires_tick {
            return None;
        }
        match self.signal {
            Signal::Direct => None,
            Signal::Override => Some(packets::override_ability(
                self.caster_wire,
                u32::from(self.primary_selector),
                u32::from(self.override_selector),
                0,
            )),
            Signal::Marker {
                definition,
                instance,
            } => packets::apply_buff(
                self.caster_wire,
                self.caster_wire,
                instance,
                definition,
                (self.expires_tick - tick) as f32 / TICK_HZ as f32,
            ),
        }
    }

    pub(super) fn is_cleared_by_death(&self) -> bool {
        matches!(
            self.signal,
            Signal::Marker { definition, .. } if super::cleared_by_death(definition)
        )
    }

    pub(super) fn clear_message(&self, tick: u64) -> Option<Message> {
        match self.signal {
            Signal::Direct => None,
            Signal::Override => Some(packets::clear_override(
                self.caster_wire,
                u32::from(self.primary_selector),
            )),
            Signal::Marker { instance, .. } => {
                packets::end_buff(self.caster_wire, instance, tick >= self.expires_tick)
            }
        }
    }

    /// Super Punch and Nature's Wrath show the cooldown before the dash
    /// (ARAL 01 #4094..4098, 02 #17608..17615).
    pub(super) fn closes_before_launch(&self, tick: u64) -> bool {
        tick < self.expires_tick
            && matches!(self.ability_id, "Ability__Amael__A" | "Ability__Inara__C")
    }
}
