use crate::Room;
use crate::modes::fold_blitz;
use crate::replication::{Batch, messages::wire_id};
use halcyon_protocol::{
    ActorResource, ActorRespawnBody, DeathBody, DestroyEntityBody, HeroSpawnBody, ImpactBody,
    Opcode, ResourceChange,
};
use halcyon_sim::Kind;
use std::collections::{HashMap, HashSet};

/// Last authoritative HP written to this recording's visible hero instances.
/// The native replay player keeps its resource bars across chunk boundaries;
/// a repeated hero declaration alone does not refresh an existing bar.
#[derive(Default)]
pub(crate) struct ReplayHealth {
    last: HashMap<u32, f32>,
    declared: HashSet<u32>,
}

impl ReplayHealth {
    pub(crate) fn append(&mut self, room: &Room, seat: usize, batch: &mut Batch, checkpoint: bool) {
        if !fold_blitz::is_blitz(room.known_queue) {
            return;
        }
        // Settlement contains an ordered group of score attributes followed by
        // the statistics message. Inserting a resource between them changes how
        // the native results screen consumes those attributes.
        if batch.iter().any(|m| {
            matches!(
                m.known_opcode(),
                Some(Opcode::PostMatchStats | Opcode::EndMatch)
            )
        }) {
            return;
        }
        let (Some(viewer), Some(scene)) =
            (room.world.entities.get(seat), room.scene_views.get(seat))
        else {
            return;
        };
        let mut deaths = Vec::new();
        for message in batch.iter() {
            // Impacts and resource updates can change the native display even
            // when the net change in simulation HP over the tick is zero.
            let actor = match message.known_opcode() {
                Some(Opcode::HealthImpact) => {
                    ImpactBody::read_body(&message.body).ok().map(|m| m.target)
                }
                Some(Opcode::HeroSpawn) => {
                    if let Ok(spawn) = HeroSpawnBody::read_unpadded_or_padded(&message.body) {
                        self.declared.insert(spawn.actor);
                        self.last.remove(&spawn.actor);
                    }
                    None
                }
                Some(Opcode::DestroyEntity) => {
                    if let Ok((end, _)) = DestroyEntityBody::read_with_padding(&message.body) {
                        self.declared.remove(&end.actor);
                        self.last.remove(&end.actor);
                    }
                    None
                }
                Some(Opcode::ActorRespawn) => ActorRespawnBody::read_with_padding(&message.body)
                    .ok()
                    .map(|(m, _)| m.actor),
                Some(Opcode::ModifyActorResource) => ResourceChange::read(message)
                    .filter(|m| m.resource() == ActorResource::Hp)
                    .map(|m| m.actor),
                Some(Opcode::ActorDeath) => {
                    if let Ok(m) = DeathBody::read_body(&message.body) {
                        deaths.push(m.victim);
                    }
                    None
                }
                _ => None,
            };
            if let Some(actor) = actor {
                self.last.remove(&actor);
            }
        }
        for (index, hero) in room.world.entities.iter_views().enumerate() {
            if hero.kind != Kind::Hero {
                continue;
            }
            let actor = u32::from(wire_id(hero.id));
            let visible = room.world.visible_index(viewer.team, index);
            let witnessed_death = hero.hp() <= 0.0 && deaths.contains(&actor);
            let declared = self.declared.contains(&actor)
                || scene.knows(hero.id)
                || (hero.id == viewer.id && room.hero_slot(&hero).is_some());
            if declared && (visible || witnessed_death) {
                self.update(actor, hero.hp().max(0.0), checkpoint, batch);
            } else {
                // No hidden HP updates. Reappearance gets a fresh value even
                // if its HP happens to equal the last visible value.
                self.last.remove(&actor);
            }
        }
    }

    fn update(&mut self, actor: u32, hp: f32, checkpoint: bool, out: &mut Batch) {
        if self.last.insert(actor, hp) != Some(hp) || checkpoint {
            out.push(
                ResourceChange {
                    actor,
                    value: hp,
                    index: ActorResource::Hp.raw(),
                    set_mode: 1,
                    flags: [1, 0],
                }
                .message(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_zero_net_impact_refreshes_an_already_declared_ally_after_the_impact() {
        let (_rooms, _id, shared, _rx, mut opening) =
            crate::protocol_invariants_tests::confirm_solo_room("blitz_bots_solo", None, None);
        let room = shared.lock().unwrap();
        let ally_index = room
            .world
            .entities
            .iter_views()
            .position(|hero| {
                hero.kind == Kind::Hero
                    && hero.team == room.world.entities[0].team
                    && hero.id != room.world.entities[0].id
            })
            .unwrap();
        let actor = u32::from(wire_id(room.world.entities[ally_index].id));
        let hp = room.world.entities.hp(ally_index);
        let mut health = ReplayHealth::default();
        health.append(&room, 0, &mut opening, true);
        assert!(
            opening
                .iter()
                .filter_map(ResourceChange::read)
                .any(|row| row.resource() == ActorResource::Hp
                    && row.actor == actor
                    && row.value == hp)
        );
        let mut quiet = Vec::new();
        health.append(&room, 0, &mut quiet, false);
        assert!(quiet.is_empty());
        let mut impact = vec![halcyon_protocol::Message::health_impact(
            actor,
            actor,
            -10.0,
            0,
            halcyon_protocol::HealthImpactType::Crystal.raw(),
            0,
        )];
        health.append(&room, 0, &mut impact, false);
        assert_eq!(impact.len(), 2);
        assert!(impact[0].is(Opcode::HealthImpact));
        let row = ResourceChange::read(&impact[1]).unwrap();
        assert_eq!((row.actor, row.value, row.set_mode), (actor, hp, 1));

        let end = halcyon_protocol::EndMatchBody {
            team_word: 1,
            reason: halcyon_protocol::EndMatchReason::ScoreOrTimeLimit,
        }
        .encode_padded();
        let mut settlement = vec![end.clone()];
        health.append(&room, 0, &mut settlement, true);
        assert_eq!(settlement, [end]);
    }

    #[test]
    fn damage_healing_death_and_respawn_write_absolute_current_hp() {
        let mut health = ReplayHealth::default();
        let mut batch = Vec::new();
        for hp in [1800.0, 1257.5, 1257.5, 1500.0, 0.0, 1800.0] {
            health.update(1500, hp, false, &mut batch);
        }
        health.update(1500, 1800.0, true, &mut batch);
        let values: Vec<_> = batch
            .iter()
            .map(|message| {
                let row = ResourceChange::read(message).unwrap();
                assert_eq!(
                    (row.actor, row.resource(), row.set_mode),
                    (1500, ActorResource::Hp, 1)
                );
                row.value
            })
            .collect();
        assert_eq!(values, [1800.0, 1257.5, 1500.0, 0.0, 1800.0, 1800.0]);
    }
}
