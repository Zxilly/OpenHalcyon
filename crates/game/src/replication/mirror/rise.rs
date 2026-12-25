//! Rebuild Solo checkpoints only from the structures and units
//! declared to this connection. A new assignment to a slot drops its mirror.
use super::{ClientActorMirror, MirroredActor, Position, TICK_HZ};
use crate::replication::{Batch, compact, slots::actor_slots::FIRST_MINION_SLOT};
use halcyon_data::EntityTemplate;
use halcyon_protocol::{
    EntityLifeState, EntitySpawnBody, EntityStatMask, MASK_FULL, MASK_NORMAL, Message,
    SoloStructure, VISIBILITY_BIT_BRUSH, VISIBILITY_BIT_NORMAL, VISIBILITY_BIT_STEALTH, WireTeam,
};
use halcyon_sim::{ActorView, Kind};
#[cfg(test)]
use std::collections::HashSet;

#[derive(Clone, Debug)]
pub(super) struct RiseUnit {
    pub(super) spawn: EntitySpawnBody,
    pub(super) revealed_until: u64,
    route: Option<(u64, Position)>,
}

impl RiseUnit {
    pub(super) fn declared(mut spawn: EntitySpawnBody) -> Option<Box<Self>> {
        let template = EntityTemplate::from_raw(u16::try_from(spawn.template).ok()?)?;
        if let Some(profile) = SoloStructure::at_actor(spawn.actor) {
            if profile.slot() != spawn.slot
                || u32::from(profile.template()) != spawn.template
                || profile.team_index() + 1 != spawn.team_index
            {
                return None;
            }
        } else if template.is_solo_lane_minion() {
            if spawn.stat_mask() == EntityStatMask::Pristine {
                // c65272bb sends template defaults at birth and full stats
                // at the next checkpoint, even before the first HP delta.
                spawn.set_stat_mask(EntityStatMask::Full);
                spawn.max_hp = compact::pristine_lane_hp(template)?;
                spawn.hp = spawn.max_hp;
                spawn.set_move_speed(3.5);
                spawn.set_attack_speed(1.);
                spawn.set_stat_level(1.);
            }
        } else if !template.is_solo_camp_unit() {
            return None;
        }
        Some(Box::new(Self {
            spawn,
            route: None,
            revealed_until: 0,
        }))
    }

    pub(super) fn place(&mut self, point: Position) {
        self.spawn.position[0] = point.x;
        self.spawn.position[2] = point.y;
        self.route = None;
    }

    pub(super) fn correct(&mut self, tick: u64, point: Position) {
        self.spawn.position[0] = point.x;
        self.spawn.position[2] = point.y;
        if let Some((start, _)) = &mut self.route {
            *start = tick;
        }
    }

    pub(super) fn walk(&mut self, tick: u64, point: Position) {
        self.place(self.position(tick));
        self.route = Some((tick, point));
    }

    pub(super) fn fall(&mut self, tick: u64) {
        self.place(self.position(tick));
        self.spawn.set_life_state(EntityLifeState::Dead);
        self.spawn.hp = 0.;
    }

    fn position(&self, tick: u64) -> Position {
        let origin = Position {
            x: self.spawn.position[0],
            y: self.spawn.position[2],
        };
        let Some((start, destination)) = self.route else {
            return origin;
        };
        let seconds = tick.saturating_sub(start) as f32 / TICK_HZ as f32;
        super::advance_towards(origin, destination, self.spawn.move_speed() * seconds)
    }
}

impl ClientActorMirror {
    /// The simulation removes defeated units immediately. Their slot still
    /// belongs to the receiver until the delayed 0431 and 040B are sent.
    pub(crate) fn rise_corpses(&self) -> Vec<(u32, &EntitySpawnBody)> {
        let mut bodies: Vec<_> = self
            .actors
            .iter()
            .filter_map(|(&id, sent)| {
                let body = &sent.rise_unit.as_ref()?.spawn;
                (sent.client_dead_via_0430 && body.slot >= FIRST_MINION_SLOT).then_some((id, body))
            })
            .collect();
        bodies.sort_unstable_by_key(|(id, _)| std::cmp::Reverse(*id));
        bodies
    }
}

impl MirroredActor {
    /// All 77 revealed Solo lane deaths clear the extra mask bits before
    /// the slot is released. The other two deaths had no raised bits.
    pub(crate) fn append_rise_death_visibility(&self, out: &mut Batch) {
        let Some(unit) = &self.rise_unit else {
            return;
        };
        let spawn = &unit.spawn;
        if spawn.lane_index == EntitySpawnBody::NO_LANE_INDEX {
            return;
        }
        for (index, &mask) in spawn.visibility_mask.iter().enumerate() {
            if index != usize::from(spawn.team_index) && mask & !MASK_NORMAL != 0 {
                out.push(Message::actor_visibility(
                    spawn.actor,
                    index as u8,
                    VISIBILITY_BIT_NORMAL,
                    [mask & MASK_NORMAL, 0],
                ));
            }
        }
    }

    /// A self 61 raises bit 1 for every non-owner row. A tower always
    /// retains bit 0, even outside the opposing team's normal sight.
    #[cfg(test)]
    pub(crate) fn append_rise_visibility(
        &self,
        actor: ActorView<'_>,
        tick: u64,
        teams: &[HashSet<u32>; 2],
        out: &mut Batch,
    ) -> bool {
        let ts_mask = actor.visibility_state().true_sight_mask;
        self.append_rise_visibility_with_sight(
            actor,
            tick,
            [teams[0].contains(&actor.id), teams[1].contains(&actor.id)],
            [ts_mask & 1 != 0, ts_mask & 2 != 0],
            out,
        )
    }

    /// Updates Solo Rise structure, lane minion, and jungle monster `0x042B` rows using explicit
    /// per-team normal sight (`normal_sight[team]`) and true sight (`true_sight[team]`) flags, so
    /// an attack-revealed minion out of opposing normal sight emits `VISIBILITY_BIT_BRUSH` (`0x02`)
    /// without `MASK_NORMAL` (`0x01`), while units inside opposing turret true sight emit
    /// `VISIBILITY_BIT_STEALTH` (`0x04`, `ma = 5/7`, matching retail `c65272bb`).
    pub(crate) fn append_rise_visibility_with_sight(
        &self,
        actor: ActorView<'_>,
        tick: u64,
        normal_sight: [bool; 2],
        true_sight: [bool; 2],
        out: &mut Batch,
    ) -> bool {
        let Some(unit) = &self.rise_unit else {
            return false;
        };
        let spawn = &unit.spawn;
        if self.dead
            || spawn.template != u32::from(actor.type_id)
            || spawn.team_index != WireTeam::from_sim_team(actor.team).raw()
            || matches!(
                EntityTemplate::from_raw(actor.type_id),
                Some(EntityTemplate::BlackclawUncaptured | EntityTemplate::Ghostwing)
            )
        {
            return false;
        }
        let owner = usize::from(spawn.team_index);
        for (index, &known) in spawn.visibility_mask.iter().enumerate() {
            let mask = if index == owner {
                // Birth mask 1 clears after the first move in this frame.
                if known == EntitySpawnBody::VISIBILITY_PRISTINE_MASK {
                    continue;
                }
                MASK_FULL
            } else {
                let mut mask = if tick < unit.revealed_until
                    || (actor.kind == Kind::Neutral
                        && actor.visibility_state().attack_revealed_mask != 0)
                {
                    VISIBILITY_BIT_BRUSH
                } else {
                    0
                };
                if actor.kind == Kind::Tower {
                    mask |= MASK_NORMAL;
                } else if (1..=2).contains(&index) {
                    let team = index - 1;
                    if normal_sight[team] {
                        mask |= MASK_NORMAL;
                    }
                    if true_sight[team] {
                        mask |= VISIBILITY_BIT_STEALTH;
                    }
                }
                mask
            };
            if mask != known {
                out.push(Message::actor_visibility(
                    spawn.actor,
                    index as u8,
                    VISIBILITY_BIT_NORMAL,
                    [mask, 0],
                ));
            }
        }
        true
    }

    pub(crate) fn rise_checkpoint(
        &self,
        actor: ActorView<'_>,
        slot: u8,
        tick: u64,
        in_sight: bool,
    ) -> Option<(EntitySpawnBody, Option<Position>)> {
        let sent = self.rise_unit.as_ref()?;
        // A visible boss uses the usual 03F2 followed by its own 042B.
        // Until then retain the last declaration even in fog. A reveal
        // updates the existing slot without sending a second 03F2.
        if in_sight
            && matches!(
                EntityTemplate::from_raw(actor.type_id),
                Some(EntityTemplate::BlackclawUncaptured | EntityTemplate::Ghostwing)
            )
        {
            return None;
        }
        let mut body = sent.spawn.clone();
        if self.dead
            || !self.last_known_hp.is_finite()
            || self.slot != slot
            || body.template != u32::from(actor.type_id)
            || body.team_index != WireTeam::from_sim_team(actor.team).raw()
        {
            return None;
        }
        let waypoint = if in_sight {
            body.hp = actor.hp();
            body.max_hp = actor.max_hp();
            body.position[0] = actor.position().x;
            body.position[2] = actor.position().y;
            None
        } else {
            // Only the last delivered path may advance under fog. Prediction
            // and stop suppression in the live projector can use private data.
            let position = sent.position(tick);
            body.position[0] = position.x;
            body.position[2] = position.y;
            body.hp = self.last_known_hp.min(body.max_hp);
            sent.route
                .map(|(_, point)| point)
                .filter(|p| *p != position)
        };
        // c65272bb checkpoints declare the balance built by earlier 0x041D rows,
        // for both teams and through fog.
        if matches!(actor.kind, Kind::Tower | Kind::Armory) {
            body.set_barrier(self.shields.barrier);
            body.set_max_barrier(self.shields.barrier);
        }
        (body.hp > 0. && body.hp <= body.max_hp).then_some((body, waypoint))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replication::{attack_reveal_buff_message, messages::wire_id};
    use halcyon_protocol::{BuffDefinition, ModifyVisibilityBody, MoveToBody, Opcode};

    fn visibility(batch: &[Message], actor: u32) -> Vec<(u8, u8, [u8; 2])> {
        batch
            .iter()
            .filter(|m| m.is(Opcode::ModifyVisibility))
            .map(|m| ModifyVisibilityBody::read_body(&m.body).unwrap())
            .filter(|row| row.actor == actor)
            .map(|row| (row.index, row.state, row.masks))
            .collect()
    }

    #[tokio::test]
    async fn rise_birth_announces_all_six_corners_then_refreshes_only_the_owner_mask() {
        let (_rooms, _, shared, mut rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        room.world.tick = 19 * TICK_HZ - 1;
        let mut drain = || {
            std::iter::from_fn(|| rx.try_recv().ok())
                .flat_map(|d| d.into_records())
                .collect::<Batch>()
        };
        room.tick();
        let first = drain();
        room.tick();
        let second = drain();
        room.tick();
        let third = drain();
        // c65272bb #7001..7012 and #7121..7136, player-independent slots.
        let corners = [
            (-72.61, -6.63),
            (-69., 0.),
            (-72.61, 6.63),
            (72.61, -6.63),
            (69., 0.),
            (72.61, 6.63),
        ];
        let mut seen = [false; 6];
        for (i, m) in first
            .iter()
            .enumerate()
            .filter(|(_, m)| m.is(Opcode::EntitySpawn))
        {
            let Some(body) = compact::pristine_lane_birth(&m.body) else {
                continue;
            };
            let lane = usize::from(body.lane_index);
            assert!(!std::mem::replace(&mut seen[lane], true));
            assert!(first[i + 1].is(Opcode::MoveTo));
            let point = MoveToBody::read_body(&first[i + 1].body).unwrap();
            assert_eq!(point.selector, body.slot);
            assert_eq!((point.x, point.y), corners[lane]);
            assert_eq!(
                visibility(&first, body.actor),
                [(body.team_index, 1, [0, 0])]
            );
            assert_eq!(
                visibility(&second, body.actor),
                [(body.team_index, 1, [15, 0])]
            );
            assert!(visibility(&third, body.actor).is_empty());
        }
        assert!(seen.into_iter().all(|hit| hit));
    }

    #[tokio::test]
    async fn rise_lane_death_clears_reveal_rows_and_keeps_both_team_masks() {
        let (_rooms, _, shared, _rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        room.world.tick = 19 * TICK_HZ - 1;
        room.tick();
        room.tick();
        let id = room
            .world
            .entities
            .iter()
            .find(|e| e.kind == Kind::Minion && e.team == 1)
            .unwrap()
            .id;
        let wire = u32::from(wire_id(id));
        let mirror = &mut room.scene_views[0].mirror;
        let mut out = Vec::new();
        mirror
            .get(id)
            .unwrap()
            .append_rise_death_visibility(&mut out);
        assert!(out.is_empty());
        // c65272bb #13146..13152 and #14964..14970.
        for i in [0, 1, 3, 4, 5, 6, 7] {
            let mask = if i == 1 { 3 } else { 2 };
            mirror.observe_sent(&Message::actor_visibility(wire, i, 1, [mask, 0]), 400);
        }
        mirror
            .get(id)
            .unwrap()
            .append_rise_death_visibility(&mut out);
        assert_eq!(
            visibility(&out, wire),
            [0, 1, 3, 4, 5, 6, 7].map(|i| (i, 1, [u8::from(i == 1), 0]))
        );
        mirror.observe_flush(&out, 402);
        out.clear();
        mirror
            .get(id)
            .unwrap()
            .append_rise_death_visibility(&mut out);
        assert!(out.is_empty());
    }

    #[tokio::test]
    async fn rise_tower_reveal_changes_seven_rows_once_and_extends_on_refresh() {
        let (_rooms, _, shared, _rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        room.tick();
        let id = 2011 - u32::from(wire_id(0));
        let index = room.world.entities.gameplay_index(id).unwrap();
        let mut pass = |tick: u64, pulse: bool| {
            if pulse {
                let msg =
                    attack_reveal_buff_message(id, tick as u32, BuffDefinition::Revealed).unwrap();
                room.scene_views[0].mirror.observe_sent(&msg, tick);
            }
            let mut out = Vec::new();
            let sent = room.scene_views[0].mirror.get(id).unwrap();
            assert!(sent.append_rise_visibility(
                room.world.entities.view(index),
                tick,
                &Default::default(),
                &mut out
            ));
            room.scene_views[0].mirror.observe_flush(&out, tick);
            visibility(&out, 2011)
        };
        // c65272bb #17233..17239 and #22367..22373.
        let rows = |mask| [0, 1, 3, 4, 5, 6, 7].map(|i| (i, 1, [mask, 0]));
        assert!(pass(2, false).is_empty());
        assert_eq!(pass(3, true), rows(3));
        assert!(pass(12, true).is_empty());
        assert!(pass(3 + halcyon_sim::ATTACK_REVEAL_TICKS, false).is_empty());
        assert_eq!(pass(12 + halcyon_sim::ATTACK_REVEAL_TICKS, false), rows(1));
    }

    #[tokio::test]
    async fn rise_neutral_camp_unit_emits_seven_reveal_rows_matching_c65272bb() {
        let (_rooms, _, shared, _rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        // Advance to Solo Rise camp spawn so jungle camp units are declared.
        room.world.tick = halcyon_sim::map_5v5::CAMP_SPAWN_TICK - 1;
        room.tick();
        let (index, id) = room
            .world
            .entities
            .iter()
            .enumerate()
            .find_map(|(index, entity)| {
                (entity.kind == Kind::Neutral
                    && EntityTemplate::from_raw(entity.type_id) == Some(EntityTemplate::SmallBear)
                    && room.scene_views[0].mirror.get(entity.id).is_some())
                .then_some((index, entity.id))
            })
            .expect("declared Solo Rise SmallBear camp unit");
        let wire = u32::from(wire_id(id));
        let mut teams: [HashSet<u32>; 2] = Default::default();
        teams[0].insert(id);

        // Simulate attack reveal on the neutral camp monster while Blue team sees it.
        let mut vis = room.world.entities.view(index).visibility_state();
        vis.attack_revealed_mask = 1 << 0;
        room.world.entities.set_visibility_state(index, vis);
        let mut out = Vec::new();
        let tick = room.world.tick;
        assert!(
            room.scene_views[0]
                .mirror
                .get(id)
                .unwrap()
                .append_rise_visibility(room.world.entities.view(index), tick, &teams, &mut out)
        );
        room.scene_views[0].mirror.observe_flush(&out, tick);
        let expected_revealed: Vec<_> = (1u8..8)
            .map(|viewer| (viewer, 1, [if viewer == 1 { 3 } else { 2 }, 0]))
            .collect();
        assert_eq!(visibility(&out, wire), expected_revealed);
        assert_eq!(
            room.scene_views[0]
                .mirror
                .get(id)
                .unwrap()
                .rise_unit
                .as_ref()
                .unwrap()
                .spawn
                .visibility_mask,
            [15, 3, 2, 2, 2, 2, 2, 2]
        );

        // Clearing attack reveal drops non-owner viewers back to [15, 1, 0, 0, 0, 0, 0, 0].
        vis.attack_revealed_mask = 0;
        room.world.entities.set_visibility_state(index, vis);
        out.clear();
        assert!(
            room.scene_views[0]
                .mirror
                .get(id)
                .unwrap()
                .append_rise_visibility(
                    room.world.entities.view(index),
                    tick + 1,
                    &teams,
                    &mut out
                )
        );
        room.scene_views[0].mirror.observe_flush(&out, tick + 1);
        let expected_cleared: Vec<_> = (1u8..8)
            .map(|viewer| (viewer, 1, [u8::from(viewer == 1), 0]))
            .collect();
        assert_eq!(visibility(&out, wire), expected_cleared);
    }

    #[tokio::test]
    async fn rise_minion_attack_reveal_out_of_normal_sight_emits_mask_two() {
        let (_rooms, _, shared, _rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        room.world.tick = 19 * TICK_HZ - 1;
        room.tick();
        room.tick();
        let (index, id) = room
            .world
            .entities
            .iter()
            .enumerate()
            .find_map(|(i, e)| (e.kind == Kind::Minion && e.team == 0).then_some((i, e.id)))
            .expect("Solo Rise spawns Blue lane minion");
        let wire = u32::from(wire_id(id));
        let tick = room.world.tick;
        let reveal_msg =
            attack_reveal_buff_message(id, tick as u32, BuffDefinition::Revealed).unwrap();
        room.scene_views[0].mirror.observe_sent(&reveal_msg, tick);

        let mut out = Vec::new();
        assert!(
            room.scene_views[0]
                .mirror
                .get(id)
                .unwrap()
                .append_rise_visibility_with_sight(
                    room.world.entities.view(index),
                    tick,
                    [false, false],
                    [false, false],
                    &mut out
                )
        );
        room.scene_views[0].mirror.observe_flush(&out, tick);
        assert_eq!(
            room.scene_views[0]
                .mirror
                .get(id)
                .unwrap()
                .rise_unit
                .as_ref()
                .unwrap()
                .spawn
                .visibility_mask,
            [2, 15, 2, 2, 2, 2, 2, 2]
        );
        assert_eq!(
            visibility(&out, wire),
            [0, 2, 3, 4, 5, 6, 7].map(|viewer| (viewer, 1, [2, 0]))
        );
    }

    #[tokio::test]
    async fn rise_minion_under_enemy_turret_true_sight_emits_stealth_mask() {
        let (_rooms, _, shared, _rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        room.world.tick = 19 * TICK_HZ - 1;
        room.tick();
        room.tick();
        let (index, id) = room
            .world
            .entities
            .iter()
            .enumerate()
            .find_map(|(i, e)| (e.kind == Kind::Minion && e.team == 0).then_some((i, e.id)))
            .expect("Solo Rise spawns Blue lane minion");
        let wire = u32::from(wire_id(id));
        let tick = room.world.tick;
        let mut out = Vec::new();
        assert!(
            room.scene_views[0]
                .mirror
                .get(id)
                .unwrap()
                .append_rise_visibility_with_sight(
                    room.world.entities.view(index),
                    tick,
                    [true, true],
                    [false, true],
                    &mut out,
                )
        );
        room.scene_views[0].mirror.observe_flush(&out, tick);
        assert_eq!(
            visibility(&out, wire)
                .into_iter()
                .find(|(viewer, _, _)| *viewer == 2),
            Some((2, 1, [halcyon_protocol::MASK_NORMAL_STEALTH, 0]))
        );
    }
}
