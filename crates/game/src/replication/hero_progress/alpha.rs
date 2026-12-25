use halcyon_protocol::{ActorResource, AttributeChange, Message, ResourceChange};
use halcyon_sim::World;

use super::wire_id;

pub(crate) const ATTRIBUTE_MAX_ALT_HP: u8 = 44;

pub(super) fn append_level(out: &mut Vec<Message>, world: &World, id: u32, level: u8) {
    let Some((growth, capacity)) = world.alpha_reboot_level(id, level) else {
        return;
    };
    let actor = u32::from(wire_id(id));
    out.push(
        AttributeChange {
            actor,
            source: u32::MAX,
            value: growth,
            index: ATTRIBUTE_MAX_ALT_HP,
            layer: 0,
            set_mode: 0,
        }
        .message(),
    );
    // ff8a37e1 #55971: even during Rebooting, the level event sets
    // resource 1 to capacity. The active body's HP is a separate resource.
    out.push(
        ResourceChange {
            actor,
            value: capacity,
            index: ActorResource::AlternateHp.raw(),
            set_mode: 1,
            flags: [1, 0],
        }
        .message(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Opcode, transport::recording::is_recordable_message};
    use halcyon_data::EntityTemplate;
    use halcyon_protocol::HeroSpawnBody;
    use halcyon_sim::{Event, ProgressionEvent};

    #[test]
    fn reboot_pool_matches_solo_and_aral_level_sequences() {
        // 041C[44], 041D[1], 041C[39] float words from c65272bb @101.166
        // and ff8a37e1 #11578,24576,37169,42636,55971,63092,75387,82959.
        let mut world = World::new(11, 10);
        world.use_sovereigns_rise_5v5(None).unwrap();
        world.entities[1].type_id = EntityTemplate::Alpha.as_raw();
        let mut spawn = HeroSpawnBody::default();
        super::super::set_spawn(&world, &mut spawn, world.entities.view(1));
        assert_eq!((spawn.alt_hp, spawn.max_alt_hp), (0., 600.));
        check_level(&world, 2, 0x4335_d174, 0x4443_745d, 0x42a8_0000);

        let mut world = World::new(11, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[]).unwrap();
        world.use_aral_lane().unwrap();
        world.entities[1].type_id = EntityTemplate::Alpha.as_raw();
        // Publish several level events from the same post-award world.
        world.entities.set_level(1, 12);
        for (level, growth, pool, xp) in [
            (5, 0x4335_d170, 0x44a5_e8ba, 0x4302_0000),
            (6, 0x4335_d178, 0x44bc_a2e9, 0x430c_0000),
            (7, 0x4335_d170, 0x44d3_5d17, 0x4316_0000),
            (8, 0x4335_d178, 0x44ea_1746, 0x4320_0000),
            (9, 0x4335_d170, 0x4500_68ba, 0x432a_0000),
            (10, 0x4335_d170, 0x450b_c5d1, 0x4334_0000),
            (11, 0x4335_d180, 0x4517_22e9, 0x433e_0000),
            (12, 0x4335_d170, 0x4522_8000, 0x4348_0000),
        ] {
            check_level(&world, level, growth, pool, xp);
        }

        world.entities[1].type_id = EntityTemplate::Ringo.as_raw();
        let mut out = Vec::new();
        append_level(&mut out, &world, 2, 6);
        assert!(out.is_empty());
    }

    fn check_level(world: &World, level: u8, growth: u32, pool: u32, xp: u32) {
        let event = Event::Progression(ProgressionEvent::Level { id: 2, level });
        let mut out = Vec::new();
        assert!(super::super::append(world, &mut out, &event, |_| false));
        assert!(out.is_empty());
        assert!(super::super::append(world, &mut out, &event, |_| true));
        assert_eq!(out.len(), 4);
        for msg in &mut out {
            assert!(is_recordable_message(msg.clone()), "{msg:?}");
            msg.pad_transport_body();
            assert_eq!(msg.body[..4], [0, 0, 5, 0xdd]);
        }
        assert!(out[0].is(Opcode::LevelUp));
        assert_eq!(out[0].body[4..], [0, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
        for (msg, value, index, mode) in [(&out[1], growth, 44, 0), (&out[3], xp, 39, 1)] {
            assert!(msg.is(Opcode::ModifyActorAttribute));
            assert_eq!(msg.body[4..8], [0xff; 4]);
            assert_eq!(msg.body[8..12], value.to_be_bytes());
            assert_eq!(msg.body[12..], [index, 0, mode, 0, 0, 0, 0, 0, 0, 0]);
        }
        assert!(out[2].is(Opcode::ModifyActorResource));
        assert_eq!(out[2].body[4..8], pool.to_be_bytes());
        assert_eq!(out[2].body[8..], [1, 1, 1, 0, 0, 0]);
    }
}
