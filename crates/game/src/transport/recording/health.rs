use crate::Room;
use crate::modes::fold_blitz;
use crate::replication::{Batch, messages::wire_id};
use halcyon_protocol::{
    ActorResource, ActorRespawnBody, AttributeChange, DeathBody, DestroyEntityBody, HeroSpawnBody,
    ImpactBody, Opcode, ResourceChange,
};
use halcyon_sim::{AlphaRebootTimer, Kind, NativeItemStat};
use std::collections::{HashMap, HashSet};

/// Last authoritative HP written to this recording's visible hero instances.
/// The native replay player keeps its resource bars across chunk boundaries;
/// a repeated hero declaration alone does not refresh an existing bar.
#[derive(Default)]
pub(crate) struct ReplayHealth {
    last: HashMap<u32, f32>,
    last_max: HashMap<u32, f32>,
    declared: HashSet<u32>,
}

impl ReplayHealth {
    pub(crate) fn append(&mut self, room: &Room, seat: usize, batch: &mut Batch, checkpoint: bool) {
        // 5v5 Sovereign's Rise checkpoints already populate `HeroSpawnBody`
        // base/bonus max HP and live `0x041C(index=0, layer=1, set_mode=0)` +
        // `0x0434`/`0x041D`/`0x041E` streams (retail `c65272bb` never emits
        // `0x041C(index=0, set_mode=1)` or checkpoint `0x041C`/`0x041D`).
        if !fold_blitz::is_managed(room.known_queue) {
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
        let mut hp_resource_sent = HashSet::new();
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
                        self.last_max.remove(&spawn.actor);
                    }
                    None
                }
                Some(Opcode::DestroyEntity) => {
                    if let Ok((end, _)) = DestroyEntityBody::read_with_padding(&message.body) {
                        self.declared.remove(&end.actor);
                        self.last.remove(&end.actor);
                        self.last_max.remove(&end.actor);
                    }
                    None
                }
                Some(Opcode::ActorRespawn) => {
                    let actor = ActorRespawnBody::read_with_padding(&message.body)
                        .ok()
                        .map(|(m, _)| m.actor);
                    if let Some(id) = actor {
                        self.last_max.remove(&id);
                    }
                    actor
                }
                Some(Opcode::ModifyActorAttribute) => {
                    if let Some(row) = AttributeChange::read(message)
                        && row.index == u8::from(NativeItemStat::Health)
                    {
                        self.last_max.remove(&row.actor);
                    }
                    None
                }
                Some(Opcode::ModifyActorResource) => {
                    if let Some(row) =
                        ResourceChange::read(message).filter(|m| m.resource() == ActorResource::Hp)
                    {
                        hp_resource_sent.insert(row.actor);
                    }
                    None
                }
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
                // ff8a37e1 #12080..12093: 042F + 683 switch damage to
                // alternate HP. A positive primary 041D ends Reboot. Keep
                // the cap refresh, but never publish that pool as primary.
                let rebooting = matches!(
                    room.world.alpha_reboot_timer(hero.id),
                    Some(AlphaRebootTimer::Rebooting { .. })
                );
                let live_hp_sent = hp_resource_sent.contains(&actor)
                    && self.last.contains_key(&actor)
                    && !checkpoint;
                self.update_with_live(
                    actor,
                    (!rebooting).then(|| hero.hp().max(0.0)),
                    hero.max_hp(),
                    checkpoint,
                    live_hp_sent,
                    batch,
                );
            } else {
                // No hidden HP updates. Reappearance gets a fresh value even
                // if its HP happens to equal the last visible value.
                self.last.remove(&actor);
                self.last_max.remove(&actor);
            }
        }
    }

    #[cfg(test)]
    fn update(&mut self, actor: u32, hp: f32, max_hp: f32, checkpoint: bool, out: &mut Batch) {
        self.update_with_live(actor, Some(hp), max_hp, checkpoint, false, out);
    }

    fn update_with_live(
        &mut self,
        actor: u32,
        primary_hp: Option<f32>,
        max_hp: f32,
        checkpoint: bool,
        live_hp_sent: bool,
        out: &mut Batch,
    ) {
        let refresh_max = self.last_max.insert(actor, max_hp) != Some(max_hp) || checkpoint;
        if refresh_max {
            // HeroSpawnBody stores a base, flat bonus and percentage. Our full
            // hero snapshot puts the effective World maximum into the base.
            // Clear both stale item layers before setting current HP, which
            // the client clamps to its local maximum.
            const BASE: u8 = 0;
            const FLAT_BONUS: u8 = 1;
            const PERCENT_BONUS: u8 = 2;
            for (layer, value) in [(FLAT_BONUS, 0.0), (PERCENT_BONUS, 0.0), (BASE, max_hp)] {
                out.push(
                    AttributeChange {
                        actor,
                        source: u32::MAX,
                        value,
                        index: u8::from(NativeItemStat::Health),
                        layer,
                        set_mode: 1,
                    }
                    .message(),
                );
            }
        }
        let Some(hp) = primary_hp else {
            self.last.remove(&actor);
            return;
        };
        let changed = self.last.insert(actor, hp) != Some(hp);
        if (!live_hp_sent && changed) || refresh_max {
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
    async fn fold_reboot_preserves_alternate_damage_until_primary_health_returns() {
        let (_rooms, _, shared, _rx, mut opening) =
            crate::protocol_invariants_tests::confirm_solo_roster(
                "standard_bots_solo",
                Some(&["Alpha"]),
                None,
                None,
            );
        let mut room = shared.lock().unwrap();
        let mut health = ReplayHealth::default();
        let primary = |batch: &[halcyon_protocol::Message]| {
            batch.iter().filter_map(ResourceChange::read).find(|row| {
                row.actor == 1500 && row.resource() == ActorResource::Hp && row.set_mode == 1
            })
        };
        health.append(&room, 0, &mut opening, true);
        assert!(primary(&opening).is_some());
        room.world.tick = 60 * halcyon_sim::TICK_HZ;
        room.world.apply_true_damage(1, 50_000.);
        let Some(AlphaRebootTimer::Rebooting {
            instance,
            remaining,
        }) = room.world.alpha_reboot_timer(1)
        else {
            panic!("expected Reboot")
        };
        let mut start = crate::abilities::legacy::reboot::start_messages(1, instance).unwrap();
        health.append(&room, 0, &mut start, false);
        assert!(primary(&start).is_none());
        let damage = ResourceChange {
            actor: 1500,
            value: -20.,
            index: ActorResource::AlternateHp.raw(),
            set_mode: 0,
            flags: [1, 0],
        }
        .message();
        let mut checkpoint = vec![damage.clone()];
        health.append(&room, 0, &mut checkpoint, true);
        assert_eq!(checkpoint[0], damage);
        assert!(primary(&checkpoint).is_none());
        assert!(
            checkpoint
                .iter()
                .filter_map(AttributeChange::read)
                .any(|row| row.actor == 1500 && row.index == u8::from(NativeItemStat::Health))
        );
        for _ in 0..=(remaining * halcyon_sim::TICK_HZ as f32) as u64 {
            room.world.step();
        }
        assert!(matches!(
            room.world.alpha_reboot_timer(1),
            Some(AlphaRebootTimer::Recharging { .. })
        ));
        let mut recovered = Vec::new();
        health.append(&room, 0, &mut recovered, false);
        assert_eq!(
            primary(&recovered).unwrap().value,
            room.world.entities.hp(0)
        );
    }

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
            health.update(1500, hp, 1800.0, false, &mut batch);
        }
        health.update(1500, 1800.0, 1800.0, true, &mut batch);
        let values: Vec<_> = batch
            .iter()
            .filter_map(ResourceChange::read)
            .map(|row| {
                assert_eq!(
                    (row.actor, row.resource(), row.set_mode),
                    (1500, ActorResource::Hp, 1)
                );
                row.value
            })
            .collect();
        assert_eq!(values, [1800.0, 1257.5, 1500.0, 0.0, 1800.0, 1800.0]);
    }

    #[test]
    fn changing_the_maximum_resends_current_hp_after_setting_the_new_cap() {
        let mut health = ReplayHealth::default();
        let mut batch = Vec::new();
        health.update(1501, 2000.0, 2437.0, false, &mut batch);
        batch.clear();
        health.update(1501, 2000.0, 4237.0, false, &mut batch);
        let layers: Vec<_> = batch
            .iter()
            .filter_map(AttributeChange::read)
            .map(|row| (row.index, row.layer, row.set_mode, row.value))
            .collect();
        assert_eq!(layers, [(0, 1, 1, 0.0), (0, 2, 1, 0.0), (0, 0, 1, 4237.0)]);
        let current = ResourceChange::read(batch.last().unwrap()).unwrap();
        assert_eq!(
            (current.actor, current.value, current.resource()),
            (1501, 2000.0, ActorResource::Hp)
        );
    }

    #[tokio::test]
    async fn solo_rise_skips_synthetic_replay_health_041c_and_041d_overlays() {
        let (_rooms, _id, shared, _rx, mut opening) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let room = shared.lock().unwrap();
        let before_len = opening.len();
        let mut health = ReplayHealth::default();
        health.append(&room, 0, &mut opening, true);
        assert_eq!(
            opening.len(),
            before_len,
            "5v5 Solo Rise opening must not append synthetic ReplayHealth 0x041C/0x041D rows"
        );
        assert!(
            opening
                .iter()
                .filter_map(AttributeChange::read)
                .all(|row| !(row.index == u8::from(NativeItemStat::Health) && row.set_mode == 1)),
            "5v5 Solo Rise opening must never emit 0x041C(index=0, set_mode=1)"
        );
        let mut checkpoint = Vec::new();
        health.append(&room, 0, &mut checkpoint, true);
        assert!(
            checkpoint.is_empty(),
            "5v5 Solo Rise checkpoints must not inject synthetic 0x041C(index=0, set_mode=1) or 0x041D(Hp) overlays"
        );
    }
}
