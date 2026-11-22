use crate::maps::{blitz::BlitzObjectiveKind, fold_3v3 as fold, sovereigns_5v5 as five};
use crate::{Position, Room};
use halcyon_data::EntityTemplate;

const FIRST_CAMP_MARKER: u32 = 6580;
const FIRST_CAMP_SLOT: u8 = 40;

#[derive(Clone, Copy, Debug)]
pub struct MinimapCamp {
    pub actor: u32,
    pub template: EntityTemplate,
    pub slot: u8,
    pub position: Position,
    pub populated: bool,
    pub next_spawn_tick: Option<u64>,
    pub first_spawn_tick: Option<u64>,
    pub cached_visibility: [Option<five::CampVisibilityState5v5>; 3],
}

impl Room<'_> {
    pub fn minimap_camps(&self) -> Vec<MinimapCamp> {
        use EntityTemplate::{MinimapIconGoldMiner, MinimapIconKraken, MinimapIconSpawnCamp};

        if self.is_5v5_enabled() {
            return self.minimap_camps_5v5();
        }
        let marker =
            |index, template, position, populated, next_spawn_tick, first_spawn_tick| MinimapCamp {
                actor: FIRST_CAMP_MARKER + u32::from(index),
                template,
                slot: FIRST_CAMP_SLOT + index,
                position,
                populated,
                next_spawn_tick,
                first_spawn_tick,
                cached_visibility: [None; 3],
            };
        if let Some(blitz) = self.blitz_state() {
            return blitz
                .objectives
                .iter()
                .zip(0..)
                .map(|(camp, index)| {
                    let sentry = !matches!(
                        camp.kind,
                        BlitzObjectiveKind::HealCamp | BlitzObjectiveKind::NeutralCamp
                    );
                    marker(
                        index,
                        if sentry {
                            MinimapIconGoldMiner
                        } else {
                            MinimapIconSpawnCamp
                        },
                        camp.anchor,
                        camp.members.iter().any(Option::is_some),
                        camp.respawn_tick,
                        camp.first_spawn_tick,
                    )
                })
                .collect();
        }
        let Some(state) = self.halcyon_fold_state() else {
            return Vec::new();
        };
        let mut camps: Vec<_> = state
            .camps
            .iter()
            .zip(0..)
            .map(|(camp, index)| {
                marker(
                    index,
                    MinimapIconSpawnCamp,
                    fold::camp_marker_position(usize::from(index)),
                    !camp.members.is_empty(),
                    camp.respawn_tick,
                    Some(fold::CAMP_FIRST_SPAWN_TICK),
                )
            })
            .collect();
        camps.extend(state.minion_mines.iter().zip(8..).map(|(camp, index)| {
            marker(
                index,
                MinimapIconGoldMiner,
                camp.anchor,
                camp.entity_id.is_some(),
                camp.respawn_tick,
                Some(fold::MINION_MINE_FIRST_SPAWN_TICK),
            )
        }));
        let gold_mine = &state.gold_mine;
        camps.push(marker(
            10,
            MinimapIconGoldMiner,
            fold::GOLD_MINE_POS,
            gold_mine.entity_id.is_some(),
            gold_mine.respawn_tick.filter(|_| !gold_mine.retired),
            Some(fold::GOLD_MINE_FIRST_SPAWN_TICK),
        ));
        let (populated, next_spawn_tick) = match state.kraken {
            fold::KrakenPhase::Dormant => (false, Some(fold::KRAKEN_SPAWN_TICK)),
            fold::KrakenPhase::Jungle { .. } => (true, None),
            fold::KrakenPhase::Captured { .. } => (false, None),
            fold::KrakenPhase::Respawning { until_tick } => (false, Some(until_tick)),
        };
        camps.push(marker(
            11,
            MinimapIconKraken,
            fold::KRAKEN_POS,
            populated,
            next_spawn_tick,
            Some(fold::KRAKEN_SPAWN_TICK),
        ));
        camps
    }
}
