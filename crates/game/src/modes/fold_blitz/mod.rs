//! Game-room lifecycle, scene declarations, 0x041F mode variables, Blitz flyouts/talents,
//! and protocol integration for 3v3 Halcyon Fold (`CasualFold` / `RankedFold`) and `Blitz`.

mod opening;
mod setup;
mod tick_sync;

pub(crate) use opening::{
    allocate_aral_solo_declaration, allocate_declaration, append_center_shop_birth, append_opening,
    append_opening_snapshot, append_spawn_with_lane_bonus, control_opening,
    recordable_blitz_lane_spawn, solo_opening, solo_settlement_roster, standard_blitz_lane_index,
};
pub(crate) use setup::{
    hero_slot, is_blitz, is_managed, non_hero_skin, prepare_world, trim_to_three_per_side_roster,
};
pub(crate) use tick_sync::{
    append_blitz_score_snapshot, append_blitz_settlement_scores, publish_tick, talent_response,
};

#[cfg(test)]
#[path = "modes_3v3_blitz_tests.rs"]
mod tests;
