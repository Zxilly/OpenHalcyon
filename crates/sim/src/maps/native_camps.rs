use crate::Event;
use crate::Kind;
use crate::LifecycleEvent;
use crate::Position;
use crate::Room;
use crate::ecs::rules::Layout;
use crate::ecs::world::Stats;
use halcyon_data::EntityTemplate;
use halcyon_data::GameData;
use halcyon_data::NativeMaps;
use serde::Serialize;

use super::sovereigns_5v5::CAMP_SPAWN_TICK as FIRST_APPEARANCE;

pub const NEUTRAL_TEAM: u8 = 2;

#[derive(Serialize)]
pub(crate) struct NativeCampUnit {
    stats: Stats,
    position: Position,
}

fn lineup(id: &str) -> &'static [(EntityTemplate, &'static str)] {
    use EntityTemplate::*;
    match id {
        "NeutralCampA" | "NeutralCampC" => &[
            (HealingTreant, "5v5_HealingTreant"),
            (SmallBear, "5v5_SmallBear"),
        ],
        "NeutralCampB" => &[(BigBear, "5v5_BigBear"), (BigBear, "5v5_BigBear")],
        "NeutralCampD" => &[(GoldTreant, "5v5_GoldTreant")],
        "BuffCampA" => &[(CrystalTreant, "5v5_CrystalTreant")],
        "BuffCampB" => &[(WeaponTreant, "5v5_WeaponTreant")],
        _ => &[],
    }
}

pub(crate) fn load(maps: &NativeMaps, data: &GameData) -> Result<Vec<NativeCampUnit>, String> {
    let level = maps.solo().ok_or("Solo map missing")?;
    let mut units = Vec::new();
    for camp in maps.placed_camps(level) {
        for (index, &(template, name)) in lineup(&camp.definition.id).iter().enumerate() {
            let label = if index == 0 { "Spawn1" } else { "Spawn2" };
            let marker = camp
                .definition
                .local_spawns
                .iter()
                .find(|s| s.name == label)
                .ok_or_else(|| format!("missing {label} for {}", camp.placement.name))?;
            let [x, _, y] = camp
                .spawn_position(marker)
                .ok_or("unsupported camp placement transform")?;
            let base = data
                .unit(name)
                .ok_or_else(|| format!("missing unit base {name}"))?;
            let stats = Stats::load(template.as_raw(), base, data);
            if stats.physiology.is_none() {
                return Err(format!("missing unit definition {name}"));
            }
            units.push(NativeCampUnit {
                stats,
                position: Position { x, y },
            });
        }
    }
    if units.len() != 18 {
        return Err("Solo first-generation camp roster is incomplete".into());
    }
    Ok(units)
}

impl Room<'_> {
    pub fn install_native_camps(&mut self, data: &GameData) -> Result<(), String> {
        if self.tick != 0 || !matches!(self.layout, Layout::SoloMid { .. }) {
            return Err("camp placement requires a fresh Solo world".into());
        }
        if let Some(maps) = data.native_maps() {
            self.native_camps = Some(load(maps, data)?);
        }
        Ok(())
    }
    pub(crate) fn spawn_native_camps(&mut self, events: &mut Vec<Event>) {
        if self.tick != FIRST_APPEARANCE || !matches!(self.layout, Layout::SoloMid { .. }) {
            return;
        }
        let Some(camps) = self.native_camps.take() else {
            return;
        };
        for camp in camps {
            let id = self.spawn_with_stats(
                NEUTRAL_TEAM,
                Kind::Neutral,
                camp.stats,
                camp.position,
                false,
            );
            events.push(LifecycleEvent::Spawn { id }.into());
        }
    }

    /// A close neutral interaction uses the walk mesh, independently of brushes.
    pub(crate) fn combat_clear(
        &self,
        source_kind: Kind,
        source_pos: Position,
        target_kind: Kind,
        target_pos: Position,
    ) -> bool {
        if self.map_5v5.is_some() {
            return true;
        }
        if (source_kind == Kind::Neutral || target_kind == Kind::Neutral)
            && let Some(map) = &self.native_navigation
        {
            return map.ground_segment(source_pos, target_pos);
        }
        self.layout.clear(source_pos, target_pos)
    }
}

#[cfg(test)]
mod tests {
    use crate::{CombatEvent, LifecycleEvent};

    use super::*;

    use crate::Command;
    use crate::World;
    use crate::ecs::score::DamageSchool;
    #[test]
    fn solo_camps_match_transformed_placements_and_award_once() {
        let data = GameData::builtin();
        let mut world = World::from_data(0, 2, data).unwrap();
        world.use_solo_mid_lane().unwrap();
        world
            .install_native_navigation(data.native_maps().unwrap())
            .unwrap();
        world.install_native_camps(data).unwrap();
        let mut events = Vec::new();
        world.tick = FIRST_APPEARANCE - 1;
        world.spawn_native_camps(&mut events);
        assert!(events.is_empty());
        world.tick = FIRST_APPEARANCE;
        world.spawn_native_camps(&mut events);
        world.spawn_native_camps(&mut events);
        assert_eq!(events.len(), 18);
        let units = world
            .entities
            .iter()
            .enumerate()
            .filter(|(_, e)| e.kind == Kind::Neutral)
            .collect::<Vec<_>>();
        assert_eq!(units.len(), 18);
        for (template, x, y) in [(325, -24.29, 28.34), (326, -17.91, -22.99)] {
            assert!(units.iter().any(|&(index, e)| {
                e.type_id == template
                    && world.entities.position(index).dist(Position { x, y }) < 0.001
            }));
        }
        assert_eq!(
            units
                .iter()
                .filter(|(_, e)| e.type_id == EntityTemplate::BigBear.as_raw())
                .count(),
            4
        );
        assert!(units.iter().all(|&(idx, e)| {
            let vitals = world.entities.vitals(idx);
            e.team == NEUTRAL_TEAM && vitals.hp == vitals.max_hp
        }));
        let &(gold_idx, gold) = units
            .iter()
            .find(|&&(idx, e)| {
                e.type_id == EntityTemplate::GoldTreant.as_raw()
                    && world.entities.position(idx).x < 0.
            })
            .unwrap();
        let (id, position) = (gold.id, world.entities.position(gold_idx));
        assert!((position.x + 34.21).abs() < 0.001 && (position.y - 14.71).abs() < 0.001);
        let target = world.index(id).unwrap();
        world.entities.set_position(0, position);
        assert!(world.visible_index(0, target));
        world.command(1, Command::Attack(id)).unwrap();
        let player_gold = world.entities.gold(0);
        events.clear();
        world.hurt(1, 0, target, 1., DamageSchool::True, &mut events);
        assert_eq!(world.entities.order(target), Command::Attack(1));
        assert!(
            (0..40).flat_map(|_| world.step()).any(|event| {
                matches!(event, Event::Combat(CombatEvent::Damage { source, target: 1, .. }) if source == id)
            }),
            "a nearby attacker receives the neutral's normal retaliation"
        );
        let xp = world.entities.xp(0);
        world.hurt(1, 0, target, 2000., DamageSchool::True, &mut events);
        world.hurt(1, 0, target, 2000., DamageSchool::True, &mut events);
        assert_eq!(world.entities.gold(0) - player_gold, 220);
        assert_eq!(world.entities.xp(0), xp + 40.);
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e,Event::Lifecycle(LifecycleEvent::Death{id: dead,..}) if *dead==id))
                .count(),
            1
        );
        assert_eq!(world.scores[0].lane_last_hits, 0);
    }
}
