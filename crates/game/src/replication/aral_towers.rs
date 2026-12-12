use super::{Batch, messages::wire_id, slots::tower_aggro::View};
use halcyon_protocol::LevelUpBody;
use halcyon_sim::{Kind, TICK_HZ, World};

// ARAL ff8a37e1: 0451 game clocks and the intervening 10 Hz pulses put
// the two tower batches at approximately 240.1s and 360.1s from world start.
// The second ARAL stream confirms the first batch. No stream covers 480.1s.
const PULSE_OFFSET: u64 = TICK_HZ / 10;
const TOWER_LEVEL_TICKS: [u64; 2] = [240 * TICK_HZ + PULSE_OFFSET, 360 * TICK_HZ + PULSE_OFFSET];

pub(crate) fn append(world: &World, view: &View, out: &mut Batch) {
    if !TOWER_LEVEL_TICKS.contains(&world.tick) {
        return;
    }
    // The original sends each side in ascending static slot order, away first.
    // Destroyed towers retain their declarations. No hero XP update accompanies 0434.
    for team in [1, 0] {
        for tower in world
            .entities
            .iter()
            .filter(|e| e.team == team && e.kind == Kind::Tower)
        {
            if let Some(slot) = world.aral_structure_slot(tower.id)
                && view.registered(tower.id, slot)
            {
                out.push(
                    LevelUpBody {
                        actor: u32::from(wire_id(tower.id)),
                        operand: 1,
                    }
                    .encode_padded(),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modes::aral;
    use crate::protocol_invariants_tests::confirm_solo_room;
    use crate::transport::recording::is_recordable_message;
    use halcyon_protocol::{EntitySpawnBody, Message, Opcode};

    const TOWERS: [u32; 10] = [2011, 2012, 2013, 2014, 2015, 2003, 2004, 2005, 2006, 2007];

    fn aral_world() -> World {
        let mut world = World::new(2, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        world
    }

    fn actors(messages: &[Message]) -> Vec<u32> {
        messages
            .iter()
            .map(|m| {
                assert!(m.is(Opcode::LevelUp));
                assert_eq!(&m.body[4..], &[0, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
                assert!(is_recordable_message(m.clone()));
                u32::from_be_bytes(m.body[..4].try_into().unwrap())
            })
            .collect()
    }

    #[test]
    fn only_observed_ticks_emit_the_ten_towers_in_wire_order_including_fallen_ones() {
        let mut world = aral_world();
        let mut view = View::default();
        let opening: Batch = world
            .entities
            .iter_views()
            .filter_map(|e| aral::spawn::structure(&world, e))
            .collect();
        view.declarations(&opening);
        // The first batch includes these three towers after their 0430 deaths.
        for slot in [7, 6, 15] {
            let idx = world
                .entities
                .iter()
                .position(|e| world.aral_structure_slot(e.id) == Some(slot))
                .unwrap();
            world.entities.set_hp(idx, 0.);
        }
        let mut out = Batch::new();
        let mut ticks = Vec::new();
        for tick in 0..=10_000 {
            world.tick = tick;
            append(&world, &view, &mut out);
            if !out.is_empty() {
                ticks.push(tick);
                assert_eq!(actors(&out), TOWERS);
                out.clear();
            }
        }
        assert_eq!(ticks, [4802, 7202]);
    }

    #[test]
    fn each_view_requires_the_original_actor_and_slot() {
        let mut world = aral_world();
        world.tick = 4802;
        let tower = world
            .entities
            .iter_views()
            .find(|e| world.aral_structure_slot(e.id) == Some(7))
            .unwrap();
        let declaration = aral::spawn::structure(&world, tower).unwrap();
        let mut view = View::default();
        let mut out = Batch::new();
        append(&world, &view, &mut out);
        assert!(out.is_empty());
        let mut wrong = EntitySpawnBody::read_body(&declaration.body).unwrap();
        wrong.slot = 11;
        view.declarations(&[wrong.encode()]);
        append(&world, &view, &mut out);
        assert!(out.is_empty());
        view.declarations(&[declaration]);
        append(&world, &view, &mut out);
        assert_eq!(actors(&out), [2007]);
    }

    #[tokio::test]
    async fn phase_four_projects_only_aral_towers_without_hero_xp() {
        for mode in [
            "battle_royale_bots_solo",
            "standard_bots_solo",
            "blitz_bots_solo",
            "5v5_bots_solo",
        ] {
            let (_rooms, _, shared, _rx, _) = confirm_solo_room(mode, None, None);
            let mut room = shared.lock().unwrap();
            room.tick();
            for tick in [4802, 7202] {
                room.world.tick = tick;
                let frames = room.build_replication_frames(
                    &[],
                    &Default::default(),
                    &[vec![], vec![]],
                    &[],
                    &[],
                );
                let out = &frames[0].phase4_impacts_health;
                if mode == "battle_royale_bots_solo" {
                    assert_eq!(actors(out), TOWERS);
                } else {
                    assert!(!out.iter().any(|m| m.is(Opcode::LevelUp)), "{mode}");
                }
            }
        }
    }
}
