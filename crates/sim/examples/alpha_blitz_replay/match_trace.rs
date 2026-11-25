use halcyon_data::EntityTemplate;
use halcyon_sim::{CombatEvent, Command, Event, Kind, LifecycleEvent, ObjectiveEvent, World};
use std::collections::{BTreeMap, btree_map::Entry};

#[derive(Default)]
pub(crate) struct MatchTrace {
    actors: BTreeMap<u32, Kind>,
    lane_births: BTreeMap<(u8, u16), Vec<u32>>,
    score: [u32; 2],
    damage_until_tick: Option<u64>,
    observed_krul_objective: Option<(u32, bool, Command)>,
}

impl MatchTrace {
    pub(crate) fn new(damage_until_tick: Option<u64>) -> Self {
        Self {
            damage_until_tick,
            ..Self::default()
        }
    }

    pub(crate) fn source_window(&self, world: &World, source_tick: u64) {
        let [blue, red] = self.score;
        let winner = world.winner.map_or(-1, i16::from);
        println!(
            "match_source_window\t{source_tick}\t{}\t{blue}\t{red}\t{winner}",
            world.tick
        );
    }

    pub(crate) fn lane_actor(&self, team: u8, template: u16, ordinal: usize) -> Option<u32> {
        self.lane_births
            .get(&(team, template))?
            .get(ordinal)
            .copied()
    }

    pub(crate) fn tick(&mut self, world: &World, events: &[Event]) {
        let Some(blitz) = world.blitz_state() else {
            return;
        };
        for actor in world.entities.iter() {
            if let Entry::Vacant(entry) = self.actors.entry(actor.id) {
                entry.insert(actor.kind);
                println!(
                    "match_actor\t{}\t{}\t{:?}\t{}",
                    actor.id, actor.team, actor.kind, actor.type_id
                );
            }
        }
        if world.tick.is_multiple_of(halcyon_sim::TICK_HZ) {
            for (index, actor) in world.entities.iter().enumerate() {
                if actor.kind == Kind::Hero {
                    let position = world.entities.position(index);
                    let hp = world.entities.hp(index);
                    let order = world.entities.order(index);
                    println!(
                        "match_hero_state\t{}\t{}\t{}\t{}\t{hp}\t{order:?}",
                        world.tick, actor.id, position.x, position.y
                    );
                }
            }
        }
        if world.tick <= 75 * halcyon_sim::TICK_HZ
            && let Some((index, hero)) = world.entities.iter().enumerate().find(|(_, actor)| {
                actor.kind == Kind::Hero && actor.type_id == EntityTemplate::Hero009.as_raw()
            })
        {
            let objective = world.best_objective_for(index);
            let observed = objective.and_then(|objective| {
                world
                    .entities
                    .iter()
                    .position(|actor| actor.id == objective.entity_id)
                    .map(|target| {
                        (
                            objective.entity_id,
                            world.visible_index(hero.team, target),
                            world.entities.order(index),
                        )
                    })
            });
            if observed != self.observed_krul_objective {
                self.observed_krul_objective = observed;
                if let Some((target, visible, order)) = observed {
                    println!(
                        "match_objective_probe\t{}\t{}\t{target}\t{visible}\t{order:?}",
                        world.tick, hero.id
                    );
                }
            }
        }
        let mut score_ended = None;
        for (ordinal, event) in events.iter().enumerate() {
            let tick = world.tick;
            match *event {
                Event::Combat(CombatEvent::Damage {
                    source,
                    target,
                    amount,
                    hp,
                    ..
                }) if self.damage_until_tick.is_some_and(|last| tick <= last) => {
                    println!("match_damage\t{tick}\t{ordinal}\t{source}\t{target}\t{amount}\t{hp}");
                }
                Event::Objective(ObjectiveEvent::BlitzPoints {
                    team,
                    points,
                    source,
                    target,
                    total,
                }) => {
                    self.score[usize::from(team)] = total;
                    let [blue, red] = self.score;
                    println!(
                        "match_score\t{tick}\t{ordinal}\t{team}\t{points}\t{source}\t{target}\t{total}\t{blue}\t{red}"
                    );
                    score_ended = if total >= blitz.target_points {
                        Some("points_target")
                    } else if blitz.sudden_death && blue != red {
                        Some("sudden_death_score")
                    } else {
                        None
                    };
                }
                Event::Lifecycle(LifecycleEvent::Death { id, killer }) => {
                    let meaningful = matches!(
                        self.actors.get(&id),
                        Some(Kind::Hero | Kind::Neutral | Kind::Tower | Kind::Crystal)
                    );
                    if meaningful {
                        println!("match_death\t{tick}\t{ordinal}\t{id}\t{killer}");
                    }
                }
                Event::Lifecycle(LifecycleEvent::Spawn { id }) => {
                    if let Some(actor) = world.entities.iter().find(|actor| actor.id == id)
                        && actor.kind == Kind::Minion
                        && actor.team < 2
                    {
                        let births = self
                            .lane_births
                            .entry((actor.team, actor.type_id))
                            .or_default();
                        births.push(id);
                        let lane_ordinal = births.len() - 1;
                        println!(
                            "match_lane_spawn\t{tick}\t{ordinal}\t{id}\t{}\t{}\t{lane_ordinal}",
                            actor.team, actor.type_id
                        );
                    }
                    if let Some(camp) = blitz
                        .objectives
                        .iter()
                        .find(|camp| camp.members.contains(&Some(id)))
                    {
                        println!(
                            "match_camp_spawn\t{tick}\t{ordinal}\t{id}\t{:?}\t{}\t{}",
                            camp.kind, camp.anchor.x, camp.anchor.y
                        );
                    }
                }
                Event::Objective(ObjectiveEvent::BlitzSuddenDeath) => {
                    println!("match_sudden_death\t{tick}\t{ordinal}");
                }
                Event::Lifecycle(LifecycleEvent::End { winner }) => {
                    let reason = score_ended.unwrap_or(if blitz.remaining_ticks == 0 {
                        "timer"
                    } else {
                        "other"
                    });
                    let [blue, red] = self.score;
                    println!(
                        "match_end\t{tick}\t{ordinal}\t{winner}\t{reason}\t{blue}\t{red}\t{}",
                        blitz.remaining_ticks
                    );
                }
                _ => {}
            }
        }
        assert_eq!(self.score, blitz.team_points);
    }
}
